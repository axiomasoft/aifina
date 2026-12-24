//! Author-verified OCR field overlays preserved over late re-OCR proposals (`B58b`).
//!
//! Links each verified field and 1-indexed source page to both the immutable OCR proposal
//! (for comparison) and the author-confirmed value, exports ONLY the confirmed edition
//! toward F06, stops stale-revision overwrites with full conflict context, and blocks
//! asymmetric EDO/scan auto-merges (`Z148`, `Z150`).

use crate::adapters::tax::transaction::Transaction;
use crate::engines::archive::jcs;
use crate::engines::upd_503_ukd_502::invalid;
use aifina_core::{
    ActorId, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_docs::ocr::scan_edo_dedup::{
    DealIdentity, DedupAction, OriginalSource, ScanEdoDedupEngine,
};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
    /// Optional unaccepted pending edit retained on conflict.
    pub pending_unaccepted_edit: Option<Value>,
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
    /// Confirmed field values (`field_name` -> `confirmed_value` minor/string).
    pub confirmed_fields: BTreeMap<String, String>,
    /// Source page reference for each confirmed field.
    pub field_pages: BTreeMap<String, u32>,
    /// Original OCR proposals preserved strictly for audit/comparison (not posted values).
    pub ocr_proposals_for_comparison: BTreeMap<String, String>,
}

/// Outcome of evaluating a second source arrival (EDO vs scan) under `Z150`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceArrivalDecision {
    /// Exact EDO original may attach to the existing scan record (single group).
    AttachExactEdo {
        /// Existing scan document identifier.
        target_doc_id: DocumentId,
    },
    /// Automatic merge halted; both versions must remain visible for authorized review.
    AutoMergeStopped {
        /// Stable conflict code (`POSSIBLE_DUPLICATE_HARD_BLOCK`).
        reason: &'static str,
        /// Existing source channel.
        existing_source: OriginalSource,
        /// Incoming source channel.
        incoming_source: OriginalSource,
        /// Existing total minor string.
        existing_total_minor: String,
        /// Incoming total minor string.
        incoming_total_minor: String,
    },
    /// Economically distinct document.
    Distinct,
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_revoked", detail).with_status(403)
}

fn is_valid_minor_decimal(s: &str) -> bool {
    let trimmed = s.strip_prefix('-').unwrap_or(s);
    !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit())
}

async fn write_audit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    action: &str,
    reason: &str,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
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
    Ok(())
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
        .map(str::to_owned);
    let ocr_history_len = stored
        .get("ocrHistory")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Ok(VerifiedDraftSnapshot {
        draft_id,
        source_blob_ref: stored["source"]["blobRef"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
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
    let bound_epoch = stored["policyEpoch"].as_i64().unwrap_or(0);
    if ctx.policy_epoch < u64::try_from(bound_epoch.max(0)).unwrap_or(0) {
        return Err(forbidden("policy epoch insufficient to access OCR draft"));
    }
    Ok((rev, stored))
}

/// Confirm an author correction for one OCR field on a specific source page.
///
/// Rejects stale `expected_revision` with `409` while preserving the confirmed value,
/// the original OCR proposal, and recording the unaccepted edit for comparison.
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
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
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

    let (cur_rev, mut stored) = load_draft(db, ctx, draft_id).await?;
    let source_blob_ref = stored["source"]["blobRef"]
        .as_str()
        .ok_or_else(|| invalid("missing bound source blobRef"))?
        .to_owned();

    if cur_rev != expected_revision {
        let mut conflict_prob = ProblemDetails::from_code(
            "aifina.ocr.draft_revision_conflict",
            "draft revision changed; explicit reconciliation required",
        )
        .with_status(409);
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
        conflict_prob.instance = Some(jcs(&pending)?);
        return Err(conflict_prob);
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
    obj.remove("factsHash");
    let facts_hash = jcs_sha256_hex(&stored).map_err(invalid)?;
    stored["factsHash"] = json!(facts_hash);

    let updated = db
        .execute(
            "UPDATE doc_draft_entry SET proposed_fields=$1, revision=$2 \
             WHERE org_id=$3 AND id=$4 AND source='OCR' AND status='DRAFT' AND revision=$5",
            vec![
                jcs(&stored)?.into(),
                next_rev.into(),
                ctx.org_id.as_str().into(),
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
        now_secs,
    )
    .await?;
    parse_snapshot(draft_id.clone(), next_rev, &stored)
}

/// Record a late re-OCR proposal without overwriting any author-confirmed field.
pub async fn record_late_reocr_proposal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    attempt_key: &str,
    proposed_minor: &str,
    currency: &str,
    now_secs: i64,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    verify_org(db, ctx).await?;
    if !is_valid_minor_decimal(proposed_minor) {
        return Err(invalid("OCR proposal requires integer minor-unit string"));
    }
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
    obj.remove("factsHash");
    let facts_hash = jcs_sha256_hex(&stored).map_err(invalid)?;
    stored["factsHash"] = json!(facts_hash);

    // Keep revision & verifiedFields intact: late OCR never reverts confirmed author edits.
    db.execute(
        "UPDATE doc_draft_entry SET proposed_fields=$1 WHERE org_id=$2 AND id=$3 AND source='OCR' AND status='DRAFT'",
        vec![jcs(&stored)?.into(), ctx.org_id.as_str().into(), draft_id.as_str().into()],
    )
    .await?;
    write_audit(
        db,
        ctx,
        draft_id,
        "OCR_LATE_PROPOSAL_RECORDED",
        attempt_key,
        now_secs,
    )
    .await?;
    parse_snapshot(draft_id.clone(), cur_rev, &stored)
}

/// Export ONLY author-confirmed field values for F06 handoff.
pub async fn export_confirmed_for_f06(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    active_permission: bool,
) -> Result<ConfirmedF06Edition, ProblemDetails> {
    if !active_permission {
        return Err(forbidden(
            "permission revoked before exporting confirmed OCR fields",
        ));
    }
    verify_org(db, ctx).await?;
    let (rev, stored) = load_draft(db, ctx, draft_id).await?;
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
    Ok(ConfirmedF06Edition {
        draft_id: snap.draft_id,
        source_blob_ref: snap.source_blob_ref,
        confirmed_revision: snap.last_confirmed_revision,
        confirmed_fields,
        field_pages,
        ocr_proposals_for_comparison,
    })
}

/// Read the current verified draft snapshot under active permission.
pub async fn read_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    active_permission: bool,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    if !active_permission {
        return Err(forbidden(
            "permission revoked; both scan and EDO sources withheld",
        ));
    }
    verify_org(db, ctx).await?;
    let (rev, stored) = load_draft(db, ctx, draft_id).await?;
    parse_snapshot(draft_id.clone(), rev, &stored)
}

/// Evaluate asymmetric EDO/scan arrival order (`Z150`) with permission gating.
pub fn evaluate_source_arrival(
    active_permission: bool,
    incoming: &DealIdentity<'_>,
    incoming_source: OriginalSource,
    line_count: usize,
    existing: &DealIdentity<'_>,
    existing_source: OriginalSource,
    existing_doc_id: &DocumentId,
) -> Result<SourceArrivalDecision, ProblemDetails> {
    if !active_permission {
        return Err(forbidden(
            "permission revoked; both scan and EDO sources withheld",
        ));
    }
    Ok(
        match ScanEdoDedupEngine::compare(
            incoming,
            incoming_source,
            line_count,
            existing,
            existing_source,
            existing_doc_id,
        ) {
            DedupAction::Distinct => SourceArrivalDecision::Distinct,
            DedupAction::AttachEdoOriginalToExistingRecord(id) => {
                SourceArrivalDecision::AttachExactEdo { target_doc_id: id }
            }
            DedupAction::PossibleDuplicateHardBlock => SourceArrivalDecision::AutoMergeStopped {
                reason: "POSSIBLE_DUPLICATE_HARD_BLOCK",
                existing_source,
                incoming_source,
                existing_total_minor: existing.total.minor.to_string(),
                incoming_total_minor: incoming.total.minor.to_string(),
            },
        },
    )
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
    )
    .await
}

/// SQLite wrapper for `export_confirmed_for_f06`.
pub async fn export_confirmed_for_f06_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    active_permission: bool,
) -> Result<ConfirmedF06Edition, ProblemDetails> {
    export_confirmed_for_f06(&mut Transaction(conn), ctx, draft_id, active_permission).await
}

/// SQLite wrapper for `read_snapshot`.
pub async fn read_snapshot_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    active_permission: bool,
) -> Result<VerifiedDraftSnapshot, ProblemDetails> {
    read_snapshot(&mut Transaction(conn), ctx, draft_id, active_permission).await
}
