//! Author-verified OCR field overlays preserved over late re-OCR proposals (`B58b`).
//!
//! Links each verified field and 1-indexed source page to both the immutable OCR proposal
//! (for comparison) and the author-confirmed value, persists unaccepted edits on `409`
//! stale-revision conflicts so they survive response loss, protects late re-OCR updates
//! with draft locks + CAS `revision` checks, enforces real `authorize` + exact
//! `policy_epoch` checks, exports ONLY the confirmed edition toward F06, and routes
//! scan/EDO arrival evaluation through real `ocr::storage::identify` (`Z148`, `Z150`).

use super::{
    Evidence, Facts,
    attempt_binding::{check_policy_epoch, recompute_facts_hash},
};
use crate::adapters::tax::transaction::Transaction;
use crate::engines::archive::jcs;
use crate::engines::upd_503_ukd_502::invalid;
use aifina_docs::ocr::scan_edo_dedup::{DealIdentity, DedupAction, OriginalSource, ScanEdoDedupEngine};
use aifina_core::{
    ActorId, DocumentId, PartyId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{CustodyBlobRef, OcrExtractionResult, QueryPage};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::TaxStorePort,
};

const MAX_REOCR_CAS_ATTEMPTS: usize = 3;

/// Verified overlay record for a single OCR-extracted field on one page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedFieldOverlay {
    /// Logical field key (e.g. `"gross_total"`).
    pub field_name: String,
    /// 1-indexed page number in the immutable source document.
    pub page: u32,
    /// Immutable source custody reference (`vault://sha256/...`).
    pub source_blob_ref: String,
    /// Original OCR-proposed value retained for side-by-side comparison.
    pub proposed_value: String,
    /// Author-confirmed value exported to F06.
    pub confirmed_value: String,
    /// Actor who confirmed this field edition.
    pub author_id: ActorId,
    /// Draft revision created by this confirmation.
    pub confirmed_revision: i64,
    /// Unix timestamp in seconds when confirmed.
    pub confirmed_at: i64,
}

/// Snapshot of an OCR draft combining confirmed author overlays and OCR proposal history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedDraftSnapshot {
    /// Draft identifier.
    pub draft_id: DocumentId,
    /// Immutable source custody reference.
    pub source_blob_ref: String,
    /// Current draft revision.
    pub revision: i64,
    /// Latest confirmed revision (`0` if unconfirmed).
    pub last_confirmed_revision: i64,
    /// Canonical hash of the stored draft payload.
    pub facts_hash: String,
    /// Verified fields keyed by `field_name`.
    pub verified_fields: BTreeMap<String, VerifiedFieldOverlay>,
    /// Latest OCR-proposed gross minor string (never overwrites `verified_fields`).
    pub latest_ocr_proposed_minor: Option<String>,
    /// Count of recorded OCR proposals kept for comparison.
    pub ocr_history_len: usize,
    /// Unaccepted pending edit durably persisted on conflict for post-drop recovery.
    pub pending_unaccepted_edit: Option<Value>,
    /// Last confirmed F06 handoff record (if exported).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f06_handoff: Option<Value>,
}

/// F06 handoff payload carrying ONLY author-confirmed field values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmedF06Edition {
    /// Draft identifier.
    pub draft_id: DocumentId,
    /// Immutable source custody reference.
    pub source_blob_ref: String,
    /// Confirmed draft revision.
    pub confirmed_revision: i64,
    /// Target F06 primary document identifier when linked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_document_id: Option<DocumentId>,
    /// Confirmed field values (`field_name` -> `confirmed_value` minor/string).
    pub confirmed_fields: BTreeMap<String, String>,
    /// Source page reference for each confirmed field.
    pub field_pages: BTreeMap<String, u32>,
    /// Original OCR proposals preserved strictly for audit/comparison (not posted values).
    pub ocr_proposals_for_comparison: BTreeMap<String, String>,
}

/// Outcome of evaluating a second source arrival (EDO vs scan) under `Z150`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "decision"
)]
pub enum SourceArrivalDecision {
    /// Exact EDO original may attach to the existing scan record (single group).
    AttachExactEdo {
        /// Existing scan document identifier.
        target_doc_id: DocumentId,
    },
    /// Automatic merge halted; both versions must remain visible for authorized review.
    AutoMergeStopped {
        /// Stable conflict code (`POSSIBLE_DUPLICATE_HARD_BLOCK`).
        reason: String,
        /// Existing source channel label (`"SCAN"` or `"EDO"`).
        existing_source: String,
        /// Incoming source channel label (`"SCAN"` or `"EDO"`).
        incoming_source: String,
        /// Existing total minor string.
        existing_total_minor: String,
        /// Incoming total minor string.
        incoming_total_minor: String,
        /// Review path returned by `ocr::storage::identify` when available.
        #[serde(skip_serializing_if = "Option::is_none")]
        review_path: Option<String>,
    },
    /// Economically distinct document (or initial catalog registration).
    Distinct {
        /// Registered primary document identifier when evaluated against the DB.
        #[serde(skip_serializing_if = "Option::is_none")]
        registered_doc_id: Option<DocumentId>,
    },
}

fn source_label(src: OriginalSource) -> &'static str {
    match src {
        OriginalSource::Scan => "SCAN",
        OriginalSource::Edo => "EDO",
    }
}

fn is_valid_minor_decimal(s: &str) -> bool {
    let trimmed = s.strip_prefix('-').unwrap_or(s);
    !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit())
}

fn direction_allowed(ctx: &TenantCtx, direction_id: Option<&str>) -> bool {
    ctx.visible_direction_ids == "*"
        || ctx
            .visible_direction_ids
            .split(',')
            .any(|d| direction_id.is_some_and(|id| id == d))
}

async fn write_audit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    action: &str,
    reason: &str,
    new_json: Option<String>,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
    if let Some(payload) = new_json {
        db.execute(
            "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,new_json,reason,correlation_id) \
             VALUES($1,$2,$3,$4,$5,$6,'doc_draft_entry',$7,$8,$9,$10)",
            vec![
                ctx.org_id.as_str().into(),
                PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),
                now_secs.into(),
                kind.trim_matches('"').into(),
                ctx.actor_id.as_str().into(),
                action.into(),
                draft_id.as_str().into(),
                payload.into(),
                reason.into(),
                ctx.correlation_id.as_str().into(),
            ],
        )
        .await?;
    } else {
        db.execute(
            "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) \
             VALUES($1,$2,$3,$4,$5,$6,'doc_draft_entry',$7,$8,$9)",
            vec![
                ctx.org_id.as_str().into(),
                PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),
                now_secs.into(),
                kind.trim_matches('"').into(),
                ctx.actor_id.as_str().into(),
                action.into(),
                draft_id.as_str().into(),
                reason.into(),
                ctx.correlation_id.as_str().into(),
            ],
        )
        .await?;
    }
    Ok(())
}

fn stored_blob_ref(stored: &Value) -> &str {
    stored["source"]["blobRef"]
        .as_str()
        .or_else(|| stored["facts"]["blobRef"].as_str())
        .unwrap_or_default()
}

fn parse_snapshot(
    draft_id: DocumentId,
    revision: i64,
    stored: &Value,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    let mut verified_fields = BTreeMap::new();
    if let Some(map) = stored.get("verifiedFields").and_then(Value::as_object) {
        for (k, v) in map {
            let overlay: VerifiedFieldOverlay =
                serde_json::from_value(v.clone()).map_err(invalid)?;
            verified_fields.insert(k.clone(), overlay);
        }
    }
    let latest_ocr_proposed_minor = stored
        .get("latestOcrProposal")
        .and_then(|p| p.get("total"))
        .and_then(|t| t.get("minor"))
        .and_then(Value::as_str)
        .or_else(|| {
            stored
                .get("facts")
                .and_then(|f| f.get("amount"))
                .and_then(|t| t.get("minor"))
                .and_then(Value::as_str)
        })
        .map(str::to_owned);
    let ocr_history_len = stored
        .get("ocrHistory")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Ok(VerifiedDraftSnapshot {
        draft_id,
        source_blob_ref: stored_blob_ref(stored).to_owned(),
        revision,
        last_confirmed_revision: stored["lastConfirmedRevision"].as_i64().unwrap_or(0),
        facts_hash: stored["factsHash"].as_str().unwrap_or_default().to_owned(),
        verified_fields,
        latest_ocr_proposed_minor,
        ocr_history_len,
        pending_unaccepted_edit: stored
            .get("pendingUnacceptedEdit")
            .cloned()
            .filter(|v| !v.is_null()),
        f06_handoff: stored.get("f06Handoff").cloned().filter(|v| !v.is_null()),
    })
}

async fn load_draft(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
) -> Result<(i64, Value), ProblemDetails> {
    let row = db
        .rows(
            "SELECT status,CAST(revision AS TEXT) AS revision,CAST(proposed_fields AS TEXT) AS fields \
             FROM doc_draft_entry WHERE org_id=$1 AND id=$2 AND source='OCR'",
            vec![ctx.org_id.as_str().into(), draft_id.as_str().into()],
        )
        .await?
        .pop()
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.resource.not_found", "OCR draft not found")
                .with_status(404)
        })?;
    if row["status"] != "DRAFT" {
        return Err(ProblemDetails::from_code(
            "aifina.ocr.draft_locked",
            "OCR draft is not editable",
        )
        .with_status(409));
    }
    let rev: i64 = row["revision"].parse().map_err(invalid)?;
    let stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
    check_policy_epoch(ctx, stored["policyEpoch"].as_i64().unwrap_or(0))?;
    Ok((rev, stored))
}

/// Outcome marker persisted in a `docs.ocr_confirm_field` receipt when a stale
/// revision conflict is durably recorded for post-drop recovery.
pub(crate) const OUTCOME_DRAFT_REVISION_CONFLICT: &str = "DRAFT_REVISION_CONFLICT";

enum ConfirmFieldOutcome {
    Confirmed(VerifiedDraftSnapshot),
    Conflict {
        draft_id: DocumentId,
        revision: i64,
        pending: Value,
        problem: ProblemDetails,
    },
}

fn conflict_problem(instance: Option<String>) -> ProblemDetails {
    let mut prob = ProblemDetails::from_code(
        "aifina.ocr.draft_revision_conflict",
        "draft revision changed; explicit reconciliation required",
    )
    .with_status(409);
    prob.instance = instance;
    prob
}

/// Translate a committed `docs.ocr_confirm_field` conflict receipt back into HTTP `409`
/// after transaction commit and on idempotent replay.
pub(crate) fn check_receipt_value(value: &Value) -> Result<(), ProblemDetails> {
    if value["outcome"] == OUTCOME_DRAFT_REVISION_CONFLICT {
        let instance = value
            .get("pendingUnacceptedEdit")
            .filter(|v| !v.is_null())
            .map(jcs)
            .transpose()?;
        return Err(conflict_problem(instance));
    }
    Ok(())
}

/// Confirm an author correction for one OCR field on a specific source page.
///
/// Rejects stale `expected_revision` with `409` without modifying the draft when
/// called directly. The `CommandBus` handler [`command_confirm_field`] durably
/// commits `pendingUnacceptedEdit` and `OCR_FIELD_EDIT_CONFLICT` with
/// `outcome = "DRAFT_REVISION_CONFLICT"`, then `aifina_tax::check_receipt` translates the
/// committed receipt back to `409` post-commit and on replay.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit dual-db optimistic confirmation parameters"
)]
pub async fn confirm_field_edit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    expected_revision: i64,
    field_name: &str,
    page: u32,
    proposed_value: &str,
    confirmed_value: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    match apply_field_edit(
        db,
        ctx,
        draft_id,
        expected_revision,
        field_name,
        page,
        proposed_value,
        confirmed_value,
        now_secs,
        standalone,
        false,
    )
    .await?
    {
        ConfirmFieldOutcome::Confirmed(snap) => Ok(snap),
        ConfirmFieldOutcome::Conflict { problem, .. } => Err(problem),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit dual-db optimistic confirmation parameters"
)]
async fn apply_field_edit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    expected_revision: i64,
    field_name: &str,
    page: u32,
    proposed_value: &str,
    confirmed_value: &str,
    now_secs: i64,
    standalone: bool,
    persist_conflict: bool,
) -> Result<ConfirmFieldOutcome, ProblemDetails> {
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
    verify_org(db, ctx).await?;
    if field_name.trim().is_empty() || page == 0 {
        return Err(invalid("fieldName must be non-empty and page must be >= 1"));
    }
    if (field_name.contains("total") || field_name.contains("amount"))
        && (!is_valid_minor_decimal(proposed_value) || !is_valid_minor_decimal(confirmed_value))
    {
        return Err(invalid(
            "monetary OCR fields require integer minor-unit strings",
        ));
    }

    let org = ctx.org_id.as_str();
    db.lock(org, draft_id.as_str()).await?;
    let (cur_rev, mut stored) = load_draft(db, ctx, draft_id).await?;
    let source_blob_ref = stored_blob_ref(&stored).to_owned();
    if source_blob_ref.is_empty() {
        return Err(invalid("missing bound source blobRef"));
    }

    if cur_rev != expected_revision {
        let current_confirmed = stored
            .get("verifiedFields")
            .and_then(|m| m.get(field_name))
            .and_then(|f| f.get("confirmedValue"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let pending = json!({
            "fieldName": field_name,
            "page": page,
            "expectedRevision": expected_revision,
            "actualRevision": cur_rev,
            "proposedValue": proposed_value,
            "unacceptedConfirmedValue": confirmed_value,
            "currentConfirmedValue": current_confirmed,
            "authorId": ctx.actor_id,
            "recordedAt": now_secs
        });
        let pending_jcs = jcs(&pending)?;
        if persist_conflict {
            stored["pendingUnacceptedEdit"] = pending.clone();
            let facts_hash = recompute_facts_hash(&mut stored)?;
            let updated = db
                .execute(
                    "UPDATE doc_draft_entry SET proposed_fields=$1 \
                     WHERE org_id=$2 AND id=$3 AND source='OCR' AND status='DRAFT' AND revision=$4",
                    vec![
                        jcs(&stored)?.into(),
                        org.into(),
                        draft_id.as_str().into(),
                        cur_rev.into(),
                    ],
                )
                .await?;
            if updated != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.ocr.draft_revision_conflict",
                    "concurrent modification while recording OCR field conflict",
                )
                .with_status(409));
            }
            write_audit(
                db,
                ctx,
                draft_id,
                "OCR_FIELD_EDIT_CONFLICT",
                &facts_hash,
                Some(pending_jcs.clone()),
                now_secs,
            )
            .await?;
        }
        return Ok(ConfirmFieldOutcome::Conflict {
            draft_id: draft_id.clone(),
            revision: cur_rev,
            pending,
            problem: conflict_problem(Some(pending_jcs)),
        });
    }

    let next_rev = cur_rev + 1;
    let preserved_proposal = stored
        .get("verifiedFields")
        .and_then(|m| m.get(field_name))
        .and_then(|f| f.get("proposedValue"))
        .and_then(Value::as_str)
        .unwrap_or(proposed_value)
        .to_owned();

    let overlay = VerifiedFieldOverlay {
        field_name: field_name.to_owned(),
        page,
        source_blob_ref,
        proposed_value: preserved_proposal,
        confirmed_value: confirmed_value.to_owned(),
        author_id: ctx.actor_id.clone(),
        confirmed_revision: next_rev,
        confirmed_at: now_secs,
    };

    let obj = stored
        .as_object_mut()
        .ok_or_else(|| invalid("stored fields must be object"))?;
    let vf = obj
        .entry("verifiedFields")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid("verifiedFields must be object"))?;
    vf.insert(
        field_name.to_owned(),
        serde_json::to_value(&overlay).map_err(invalid)?,
    );
    obj.insert("lastConfirmedRevision".to_owned(), json!(next_rev));
    obj.remove("pendingUnacceptedEdit");
    let facts_hash = recompute_facts_hash(&mut stored)?;

    let updated = db
        .execute(
            "UPDATE doc_draft_entry SET proposed_fields=$1, revision=$2 \
             WHERE org_id=$3 AND id=$4 AND source='OCR' AND status='DRAFT' AND revision=$5",
            vec![
                jcs(&stored)?.into(),
                next_rev.into(),
                org.into(),
                draft_id.as_str().into(),
                expected_revision.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(ProblemDetails::from_code(
            "aifina.ocr.draft_revision_conflict",
            "concurrent modification while confirming OCR field",
        )
        .with_status(409));
    }
    write_audit(
        db,
        ctx,
        draft_id,
        "OCR_FIELD_CONFIRMED",
        &facts_hash,
        None,
        now_secs,
    )
    .await?;
    Ok(ConfirmFieldOutcome::Confirmed(parse_snapshot(
        draft_id.clone(),
        next_rev,
        &stored,
    )?))
}

/// Record a late re-OCR proposal without overwriting any author-confirmed field.
///
/// Serialized by `db.lock(org, draft_id)` and guarded by CAS `AND revision=$4` with
/// bounded retries so a concurrent `confirm_field_edit` can never be clobbered.
#[expect(clippy::too_many_arguments, reason = "explicit dual-db CAS parameters")]
pub async fn record_late_reocr_proposal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    attempt_key: &str,
    proposed_minor: &str,
    currency: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
    verify_org(db, ctx).await?;
    if attempt_key.trim().is_empty() {
        return Err(invalid("attemptKey must be non-empty"));
    }
    if !is_valid_minor_decimal(proposed_minor) {
        return Err(invalid("OCR proposal requires integer minor-unit string"));
    }
    let org = ctx.org_id.as_str();
    db.lock(org, draft_id.as_str()).await?;

    for _ in 0..MAX_REOCR_CAS_ATTEMPTS {
        let (cur_rev, mut stored) = load_draft(db, ctx, draft_id).await?;
        let obj = stored
            .as_object_mut()
            .ok_or_else(|| invalid("stored fields must be object"))?;
        let history = obj
            .entry("ocrHistory")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| invalid("ocrHistory must be array"))?;
        history.push(json!({
            "attemptKey": attempt_key,
            "total": { "minor": proposed_minor, "currency": currency },
            "recordedAt": now_secs,
            "lateReplay": true
        }));
        obj.insert(
            "latestOcrProposal".to_owned(),
            json!({ "total": { "minor": proposed_minor, "currency": currency } }),
        );
        let _facts_hash = recompute_facts_hash(&mut stored)?;

        let updated = db
            .execute(
                "UPDATE doc_draft_entry SET proposed_fields=$1 \
                 WHERE org_id=$2 AND id=$3 AND source='OCR' AND status='DRAFT' AND revision=$4",
                vec![
                    jcs(&stored)?.into(),
                    org.into(),
                    draft_id.as_str().into(),
                    cur_rev.into(),
                ],
            )
            .await?;
        if updated == 1 {
            write_audit(
                db,
                ctx,
                draft_id,
                "OCR_LATE_PROPOSAL_RECORDED",
                attempt_key,
                None,
                now_secs,
            )
            .await?;
            return parse_snapshot(draft_id.clone(), cur_rev, &stored);
        }
    }
    Err(ProblemDetails::from_code(
        "aifina.ocr.draft_revision_conflict",
        "concurrent draft modification while recording late OCR proposal",
    )
    .with_status(409))
}

/// Export ONLY author-confirmed field values for F06 handoff.
///
/// When `target_document_id` is provided, verifies the target F06 primary document
/// exists in the caller's org and direction scope, is still `DRAFT`, and that
/// `gross_total` matches `doc_primary_header.gross_minor` (rejecting OCR-wrong sums).
/// Persists the `f06Handoff` record on the draft and in `sys_audit_record`.
pub async fn export_confirmed_for_f06(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    target_document_id: Option<&DocumentId>,
    now_secs: i64,
    standalone: bool,
) -> Result<ConfirmedF06Edition, ProblemDetails> {
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    db.lock(org, draft_id.as_str()).await?;
    let (rev, mut stored) = load_draft(db, ctx, draft_id).await?;
    let snap = parse_snapshot(draft_id.clone(), rev, &stored)?;
    if snap.verified_fields.is_empty() {
        return Err(invalid(
            "no author-confirmed fields available for F06 handoff",
        ));
    }
    let mut confirmed_fields = BTreeMap::new();
    let mut field_pages = BTreeMap::new();
    let mut ocr_proposals_for_comparison = BTreeMap::new();
    for (k, overlay) in snap.verified_fields {
        confirmed_fields.insert(k.clone(), overlay.confirmed_value);
        field_pages.insert(k.clone(), overlay.page);
        ocr_proposals_for_comparison.insert(k, overlay.proposed_value);
    }

    if let Some(target_id) = target_document_id {
        let row = db
            .rows(
                "SELECT h.status,h.direction_id,CAST(p.gross_minor AS TEXT) AS gross \
                 FROM doc_header h JOIN doc_primary_header p ON p.org_id=h.org_id AND p.id=h.id \
                 WHERE h.org_id=$1 AND h.id=$2",
                vec![org.into(), target_id.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    "primary document unavailable",
                )
                .with_status(404)
            })?;
        if !direction_allowed(ctx, row.get("direction_id").map(String::as_str)) {
            return Err(ProblemDetails::from_code(
                "aifina.resource.not_found",
                "primary document unavailable",
            )
            .with_status(404));
        }
        if row["status"] != "DRAFT" {
            return Err(ProblemDetails::from_code(
                "aifina.ocr.draft_locked",
                "target primary document is not editable",
            )
            .with_status(409));
        }
        if let Some(confirmed_gross) = confirmed_fields.get("gross_total")
            && confirmed_gross != &row["gross"]
        {
            return Err(invalid("ARITHMETIC_MISMATCH"));
        }
    }

    let edition = ConfirmedF06Edition {
        draft_id: snap.draft_id,
        source_blob_ref: snap.source_blob_ref,
        confirmed_revision: snap.last_confirmed_revision,
        target_document_id: target_document_id.cloned(),
        confirmed_fields,
        field_pages,
        ocr_proposals_for_comparison,
    };
    let handoff_value = serde_json::to_value(&edition).map_err(invalid)?;
    stored["f06Handoff"] = handoff_value.clone();
    let facts_hash = recompute_facts_hash(&mut stored)?;
    let updated = db
        .execute(
            "UPDATE doc_draft_entry SET proposed_fields=$1 \
             WHERE org_id=$2 AND id=$3 AND source='OCR' AND status='DRAFT' AND revision=$4",
            vec![
                jcs(&stored)?.into(),
                org.into(),
                draft_id.as_str().into(),
                rev.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(ProblemDetails::from_code(
            "aifina.ocr.draft_revision_conflict",
            "concurrent modification during F06 handoff export",
        )
        .with_status(409));
    }
    write_audit(
        db,
        ctx,
        draft_id,
        "OCR_CONFIRMED_F06_EXPORTED",
        &facts_hash,
        Some(jcs(&handoff_value)?),
        now_secs,
    )
    .await?;
    Ok(edition)
}

/// Read the current verified draft snapshot under active permission and exact `policy_epoch`.
pub async fn read_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    standalone: bool,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    authorize(ctx, Some("doc.primary.read"), standalone)?;
    verify_org(db, ctx).await?;
    let (rev, stored) = load_draft(db, ctx, draft_id).await?;
    parse_snapshot(draft_id.clone(), rev, &stored)
}

/// Evaluate asymmetric EDO/scan arrival order (`Z150`) via real `authorize`.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit scan/EDO comparison parameters"
)]
pub fn evaluate_source_arrival(
    ctx: &TenantCtx,
    incoming: &DealIdentity<'_>,
    incoming_source: OriginalSource,
    line_count: usize,
    existing: &DealIdentity<'_>,
    existing_source: OriginalSource,
    existing_doc_id: &DocumentId,
    standalone: bool,
) -> Result<SourceArrivalDecision, ProblemDetails> {
    authorize(ctx, Some("doc.primary.read"), standalone)?;
    Ok(
        match ScanEdoDedupEngine::compare(
            incoming,
            incoming_source,
            line_count,
            existing,
            existing_source,
            existing_doc_id,
        ) {
            DedupAction::Distinct => SourceArrivalDecision::Distinct {
                registered_doc_id: None,
            },
            DedupAction::AttachEdoOriginalToExistingRecord(id) => {
                SourceArrivalDecision::AttachExactEdo { target_doc_id: id }
            }
            DedupAction::PossibleDuplicateHardBlock => SourceArrivalDecision::AutoMergeStopped {
                reason: "POSSIBLE_DUPLICATE_HARD_BLOCK".into(),
                existing_source: source_label(existing_source).into(),
                incoming_source: source_label(incoming_source).into(),
                existing_total_minor: existing.total.minor.to_string(),
                incoming_total_minor: incoming.total.minor.to_string(),
                review_path: None,
            },
        },
    )
}

/// Evaluate scan/EDO arrival order (`Z150`) directly against `doc_primary_dedup_idx`
/// and `doc_edo_envelope` via `ocr::storage::identify`.
pub async fn evaluate_source_arrival_db(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    scan_facts: Option<&Facts>,
    linked: Option<&str>,
    standalone: bool,
) -> Result<SourceArrivalDecision, ProblemDetails> {
    authorize(ctx, Some("doc.primary.read"), standalone)?;
    verify_org(db, ctx).await?;
    match super::storage::identify(db, ctx, doc_id, scan_facts, linked).await {
        Ok(Some((target_doc_id, _))) if scan_facts.is_none() && target_doc_id != *doc_id => {
            Ok(SourceArrivalDecision::AttachExactEdo { target_doc_id })
        }
        Ok(Some((registered_doc_id, _))) => Ok(SourceArrivalDecision::Distinct {
            registered_doc_id: Some(registered_doc_id),
        }),
        Ok(None) => Ok(SourceArrivalDecision::Distinct {
            registered_doc_id: None,
        }),
        Err(err) if err.status == 409 && err.code == "aifina.ocr.possible_duplicate" => {
            let detail: Value = err
                .instance
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(invalid)?
                .unwrap_or_else(|| json!({}));
            Ok(SourceArrivalDecision::AutoMergeStopped {
                reason: detail["reason"]
                    .as_str()
                    .unwrap_or("POSSIBLE_DUPLICATE_HARD_BLOCK")
                    .to_owned(),
                existing_source: detail["existingSource"].as_str().unwrap_or("").to_owned(),
                incoming_source: detail["incomingSource"].as_str().unwrap_or("").to_owned(),
                existing_total_minor: detail["existingTotal"]["minor"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
                incoming_total_minor: detail["incomingTotal"]["minor"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
                review_path: detail["reviewPath"].as_str().map(str::to_owned),
            })
        }
        Err(err) => Err(err),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfirmFieldCommand {
    draft_id: DocumentId,
    expected_revision: i64,
    field_name: String,
    page: u32,
    proposed_value: String,
    confirmed_value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LateReocrCommand {
    draft_id: DocumentId,
    attempt_key: String,
    proposed_minor: String,
    currency: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExportF06Command {
    draft_id: DocumentId,
    #[serde(default)]
    target_document_id: Option<DocumentId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EvaluateArrivalCommand {
    document_id: DocumentId,
    source: String,
    #[serde(default)]
    supplier_party_id: Option<PartyId>,
    #[serde(default)]
    blob_ref: Option<String>,
    #[serde(default)]
    linked_document_id: Option<String>,
}

/// Shared `CommandBus` handler for `docs.ocr_confirm_field`.
///
/// On stale-revision conflicts, persists `pendingUnacceptedEdit` and
/// `OCR_FIELD_EDIT_CONFLICT` and returns `Ok` with `outcome = "DRAFT_REVISION_CONFLICT"`
/// so the transaction commits durable conflict evidence before `aifina_tax::check_receipt`
/// translates the receipt to `409`.
pub(crate) async fn command_confirm_field(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: ConfirmFieldCommand = serde_json::from_str(raw).map_err(invalid)?;
    match apply_field_edit(
        db,
        ctx,
        &cmd.draft_id,
        cmd.expected_revision,
        &cmd.field_name,
        cmd.page,
        &cmd.proposed_value,
        &cmd.confirmed_value,
        now_secs,
        standalone,
        true,
    )
    .await?
    {
        ConfirmFieldOutcome::Confirmed(snap) => {
            let mut out = serde_json::to_value(&snap).map_err(invalid)?;
            out["aggregateId"] = json!(snap.draft_id);
            jcs(&out)
        }
        ConfirmFieldOutcome::Conflict {
            draft_id,
            revision,
            pending,
            ..
        } => jcs(&json!({
            "aggregateId": draft_id,
            "outcome": OUTCOME_DRAFT_REVISION_CONFLICT,
            "revision": revision,
            "pendingUnacceptedEdit": pending
        })),
    }
}

/// Shared `CommandBus` handler for `docs.ocr_record_late_reocr`.
pub(crate) async fn command_late_reocr(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: LateReocrCommand = serde_json::from_str(raw).map_err(invalid)?;
    let snap = record_late_reocr_proposal(
        db,
        ctx,
        &cmd.draft_id,
        &cmd.attempt_key,
        &cmd.proposed_minor,
        &cmd.currency,
        now_secs,
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&snap).map_err(invalid)?;
    out["aggregateId"] = json!(snap.draft_id);
    jcs(&out)
}

/// Shared `CommandBus` handler for `docs.ocr_export_confirmed_f06`.
pub(crate) async fn command_export_confirmed_for_f06(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: ExportF06Command = serde_json::from_str(raw).map_err(invalid)?;
    let edition = export_confirmed_for_f06(
        db,
        ctx,
        &cmd.draft_id,
        cmd.target_document_id.as_ref(),
        now_secs,
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&edition).map_err(invalid)?;
    out["aggregateId"] = json!(edition.draft_id);
    jcs(&out)
}

/// Shared `CommandBus` handler for `docs.ocr_evaluate_source_arrival`.
pub(crate) async fn command_evaluate_source_arrival(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: EvaluateArrivalCommand = serde_json::from_str(raw).map_err(invalid)?;
    let scan_facts = match cmd.source.as_str() {
        "SCAN" => {
            let blob = cmd
                .blob_ref
                .ok_or_else(|| invalid("blobRef required for SCAN arrival"))?;
            let digest = super::attempt_binding::parse_blob_digest(&blob)?.to_owned();
            Some(Facts {
                blob_ref: CustodyBlobRef(blob.clone()),
                supplier_party_id: cmd.supplier_party_id,
                amount: None,
                payee_account: None,
                bic: None,
                evidence: Evidence::Ocr(OcrExtractionResult {
                    blob_ref: CustodyBlobRef(blob),
                    cells: Vec::new(),
                    security_flags: Default::default(),
                    raw_text_hash_sha256: digest,
                }),
                suppressed_spans: 0,
                scanner_version: [0, 0, 0],
                sanitized_pages: 0,
                confirmation: None,
            })
        }
        "EDO" => None,
        _ => return Err(invalid("source must be SCAN or EDO")),
    };
    let decision = evaluate_source_arrival_db(
        db,
        ctx,
        &cmd.document_id,
        scan_facts.as_ref(),
        cmd.linked_document_id.as_deref(),
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&decision).map_err(invalid)?;
    out["aggregateId"] = json!(cmd.document_id);
    jcs(&out)
}

/// Shared `SemanticQuery` handler for `docs.ocr_verified_draft`.
pub(crate) async fn query_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    standalone: bool,
) -> Result<QueryPage, ProblemDetails> {
    let draft_id =
        DocumentId::parse(filters["id"].as_str().unwrap_or_default()).map_err(invalid)?;
    let snap = read_snapshot(db, ctx, &draft_id, standalone).await?;
    Ok(QueryPage {
        data: serde_json::to_value(&snap).map_err(invalid)?,
        next_cursor: None,
    })
}

/// SQLite wrapper for `confirm_field_edit`.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit dual-db optimistic confirmation parameters"
)]
pub async fn confirm_field_edit_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    expected_revision: i64,
    field_name: &str,
    page: u32,
    proposed_value: &str,
    confirmed_value: &str,
    now_secs: i64,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    confirm_field_edit(
        &mut Transaction(conn),
        ctx,
        draft_id,
        expected_revision,
        field_name,
        page,
        proposed_value,
        confirmed_value,
        now_secs,
        true,
    )
    .await
}

/// SQLite wrapper for `record_late_reocr_proposal`.
pub async fn record_late_reocr_proposal_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    attempt_key: &str,
    proposed_minor: &str,
    currency: &str,
    now_secs: i64,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    record_late_reocr_proposal(
        &mut Transaction(conn),
        ctx,
        draft_id,
        attempt_key,
        proposed_minor,
        currency,
        now_secs,
        true,
    )
    .await
}

/// SQLite wrapper for `export_confirmed_for_f06`.
pub async fn export_confirmed_for_f06_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    target_document_id: Option<&DocumentId>,
    now_secs: i64,
) -> Result<ConfirmedF06Edition, ProblemDetails> {
    export_confirmed_for_f06(
        &mut Transaction(conn),
        ctx,
        draft_id,
        target_document_id,
        now_secs,
        true,
    )
    .await
}

/// SQLite wrapper for `read_snapshot`.
pub async fn read_snapshot_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    read_snapshot(&mut Transaction(conn), ctx, draft_id, true).await
}

/// SQLite wrapper for `evaluate_source_arrival_db`.
pub async fn evaluate_source_arrival_db_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    scan_facts: Option<&Facts>,
    linked: Option<&str>,
) -> Result<SourceArrivalDecision, ProblemDetails> {
    evaluate_source_arrival_db(
        &mut Transaction(conn),
        ctx,
        doc_id,
        scan_facts,
        linked,
        true,
    )
    .await
}
