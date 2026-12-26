//! Accept only unchanged rows from a saved statement selection review snapshot.
//!
//! Records per-`(intentKey, txId)` outcomes in `bnk_sync_job` (`job_kind='STATEMENT'`)
//! without creating drafts, postings, or payment transfers. Drifted rows stay on review,
//! attaching rows outside the original snapshot is refused (`409`), and mid-batch permission
//! loss halts remaining rows (`not_started`) while preserving already-accepted decisions.
use super::selection_review::{
    CurrencyBucketTotals, RowProposalInput, SnapshotCandidate, SnapshotExclusion, bucket_totals,
    classify_reason, conflict, forbidden, load_period_rows, load_review_checked,
    normalize_proposals,
};
use crate::engines::bank::storage::{encode, invalid, optional_row, scope};
use aifina_core::{PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const ACCEPT_SEL_PREFIX: &str = "sel_accept:";
const ACCEPT_SEL_KIND: &str = "STATEMENT_SELECTION_ACCEPT";
/// Command key for accepting only unchanged rows of a saved selection review.
pub(crate) use aifina_treasury::adapters::bank::statement::SELECTION_REVIEW_ACCEPT as ACCEPT_REVIEW_COMMAND;
/// Query key for reading durable accepted/stale/not-started status of an acceptance intent.
pub(crate) use aifina_treasury::adapters::bank::statement::SELECTION_REVIEW_ACCEPT_STATUS as READ_ACCEPT_QUERY;
/// Contract version emitted by selection acceptance records.
pub(crate) const SELECTION_ACCEPT_VERSION: u32 = 1;

/// Per-row outcome inside a selection acceptance decision batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SelectionRowOutcome {
    Accepted,
    Stale,
    RejectedPermissionRevoked,
    NotStarted,
}

/// Durable outcome recorded for a single `(intentKey, txId)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectionItemDecision {
    pub(crate) item_result_key: String,
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) outcome: SelectionRowOutcome,
    pub(crate) reason: Option<String>,
    pub(crate) snapshot_row_version: u64,
    pub(crate) current_row_version: Option<u64>,
    pub(crate) snapshot_article: String,
    pub(crate) current_article: Option<String>,
    pub(crate) suggestion_key: String,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
}

/// Request to accept only unchanged rows from a reviewed selection snapshot.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AcceptSelectionReviewRequest {
    pub(crate) review_id: PaymentId,
    pub(crate) expected_snapshot_digest: String,
    pub(crate) intent_key: String,
    #[serde(default)]
    pub(crate) selected_tx_ids: Option<Vec<PrefixedUlid>>,
    pub(crate) current_proposals: Vec<RowProposalInput>,
    #[serde(default)]
    pub(crate) batch_enabled: Option<bool>,
    pub(crate) decided_at_ms: i64,
}

/// Durable batch decision record for `bank.statements.selection_review.accept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectionAcceptRecord {
    pub(crate) record_kind: String,
    pub(crate) version: u32,
    pub(crate) org_id: String,
    pub(crate) connection_id: PaymentId,
    pub(crate) review_id: PaymentId,
    pub(crate) snapshot_digest: String,
    pub(crate) intent_key: String,
    pub(crate) intent_digest: String,
    pub(crate) actor_id: String,
    pub(crate) role_id: String,
    pub(crate) policy_epoch: u64,
    pub(crate) last_confirmed_version: u64,
    pub(crate) decided_at_ms: i64,
    pub(crate) stopped_reason: Option<String>,
    pub(crate) items: Vec<SelectionItemDecision>,
    pub(crate) accepted_count: usize,
    pub(crate) stale_count: usize,
    pub(crate) not_started_count: usize,
    pub(crate) accepted_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) stale_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) not_started_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) original_exclusions: Vec<SnapshotExclusion>,
    pub(crate) exclusions_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) replayed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadAcceptStatusRequest {
    intent_key: String,
}

fn accept_sel_key(intent_key: &str) -> String {
    format!("{ACCEPT_SEL_PREFIX}{intent_key}")
}

fn check_batch_enabled(enabled: Option<bool>) -> Result<(), ProblemDetails> {
    if enabled == Some(false) {
        return Err(ProblemDetails::from_code(
            "aifina.bank.batch_accept_disabled",
            "Bulk selection acceptance is disabled; keep row-by-row decisions",
        )
        .with_status(409));
    }
    Ok(())
}

fn candidate_drift_reason(
    cand: &SnapshotCandidate,
    live_row: Option<&aifina_treasury::dedup::StatementRow>,
    prop: Option<&RowProposalInput>,
) -> Result<Option<String>, ProblemDetails> {
    let amt_minor: i64 = cand.amount_minor.parse().map_err(invalid)?;
    let Some(row) = live_row else {
        return Ok(Some("row_missing".to_owned()));
    };
    if row.entry.amount.minor != amt_minor
        || row.entry.amount.currency.as_str() != cand.currency
        || row.entry.is_credit != cand.is_credit
        || row.econ_fp_sha256 != cand.econ_fp_sha256
    {
        return Ok(Some("row_fact_changed".to_owned()));
    }
    if let Some(excl) = classify_reason(row, prop) {
        return Ok(Some(excl));
    }
    let Some(p) = prop else {
        return Ok(Some("missing_proposal".to_owned()));
    };
    if p.row_version != cand.row_version {
        return Ok(Some("row_version_changed".to_owned()));
    }
    if p.proposed_article.as_deref().map(str::trim) != Some(&cand.proposed_article) {
        return Ok(Some("article_changed".to_owned()));
    }
    if p.suggestion_key.as_deref().map(str::trim) != Some(&cand.suggestion_key) {
        return Ok(Some("suggestion_key_changed".to_owned()));
    }
    Ok(None)
}

fn recompute_summary(record: &mut SelectionAcceptRecord) -> Result<(), ProblemDetails> {
    let mut acc_t = Vec::new();
    let mut stale_t = Vec::new();
    let mut ns_t = Vec::new();
    let mut acc_c = 0usize;
    let mut stale_c = 0usize;
    let mut ns_c = 0usize;
    for it in &record.items {
        let minor: i64 = it.amount_minor.parse().map_err(invalid)?;
        match it.outcome {
            SelectionRowOutcome::Accepted => {
                acc_c += 1;
                acc_t.push((it.currency.as_str(), it.is_credit, minor));
            }
            SelectionRowOutcome::Stale => {
                stale_c += 1;
                stale_t.push((it.currency.as_str(), it.is_credit, minor));
            }
            SelectionRowOutcome::RejectedPermissionRevoked | SelectionRowOutcome::NotStarted => {
                ns_c += 1;
                ns_t.push((it.currency.as_str(), it.is_credit, minor));
            }
        }
    }
    record.accepted_count = acc_c;
    record.stale_count = stale_c;
    record.not_started_count = ns_c;
    record.accepted_by_currency = bucket_totals(acc_t.into_iter())?;
    record.stale_by_currency = bucket_totals(stale_t.into_iter())?;
    record.not_started_by_currency = bucket_totals(ns_t.into_iter())?;
    Ok(())
}

async fn load_accept_raw(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<SelectionAcceptRecord>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), accept_sel_key(intent_key).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("selection accept payload"))?;
    let rec: SelectionAcceptRecord = serde_json::from_str(raw).map_err(invalid)?;
    if rec.record_kind != ACCEPT_SEL_KIND {
        return Err(invalid("unexpected selection accept record kind"));
    }
    Ok(Some(rec))
}

async fn persist_accept(
    db: &mut impl TaxStorePort,
    rec: &SelectionAcceptRecord,
    insert: bool,
) -> Result<(), ProblemDetails> {
    let raw = encode(rec)?;
    if insert {
        db.execute(
            "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
             VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
            vec![
                rec.org_id.as_str().into(),
                PaymentId::generate().as_str().into(),
                rec.connection_id.as_str().into(),
                accept_sel_key(&rec.intent_key).into(),
                raw.into(),
            ],
        )
        .await?;
    } else {
        db.execute(
            "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
            vec![
                raw.into(),
                rec.org_id.as_str().into(),
                accept_sel_key(&rec.intent_key).into(),
            ],
        )
        .await?;
    }
    Ok(())
}

fn revoked(detail: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_revoked", detail.to_string()).with_status(403)
}

async fn load_org_fence(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<String, ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT write_fence_state, CAST(placement_epoch AS TEXT) AS placement_epoch
         FROM core_organization
         WHERE id=$1 AND (tenant_account_id=$2 OR tenant_account_id IS NULL)",
        vec![ctx.org_id.as_str().into(), ctx.tenant_id.as_str().into()],
    )
    .await?
    .ok_or_else(|| revoked("Organization inaccessible or revoked"))?;
    let state = row
        .get("write_fence_state")
        .ok_or_else(|| revoked("Organization write_fence_state missing"))?;
    if state != "ACTIVE" {
        return Err(revoked(format!("Organization write fence is {state}")));
    }
    row.get("placement_epoch")
        .cloned()
        .ok_or_else(|| revoked("Organization placement_epoch missing"))
}

async fn verify_live_row_authority(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    account_id: &PrefixedUlid,
    initial_placement_epoch: &str,
) -> Result<(), ProblemDetails> {
    let current_epoch = load_org_fence(db, ctx).await?;
    if current_epoch != initial_placement_epoch {
        return Err(revoked("Organization placement epoch changed mid-batch"));
    }
    let account_ok = optional_row(
        db,
        "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND id=$2 AND connection_id=$3",
        vec![
            ctx.org_id.as_str().into(),
            account_id.as_str().into(),
            connection_id.as_str().into(),
        ],
    )
    .await?;
    if account_ok.is_none() {
        return Err(revoked("Account or connection access revoked mid-batch"));
    }
    Ok(())
}

/// Accept only unchanged candidate rows from a saved review snapshot.
///
/// Re-checks live organization write fence, placement epoch, and account binding before every row.
/// Previously accepted items remain durably saved and remaining items are left `not_started`
/// with `stopped_reason` if authority is revoked mid-batch (Z147).
pub(crate) async fn accept_selection_review_live(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &AcceptSelectionReviewRequest,
) -> Result<SelectionAcceptRecord, ProblemDetails> {
    accept_selection_review_with_guard(db, ctx, req, |_, _| Ok(())).await
}

/// Accept only unchanged candidate rows from a saved review snapshot with an optional extra check.
///
/// Always re-checks live database authority (`core_organization` write fence / placement epoch
/// and `bnk_account` binding) before every row; `check_row_authority` lets callers add stricter
/// per-row assertions while preserving already-accepted decisions on stop (Z147).
pub(crate) async fn accept_selection_review_with_guard<F>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &AcceptSelectionReviewRequest,
    mut check_row_authority: F,
) -> Result<SelectionAcceptRecord, ProblemDetails>
where
    F: FnMut(usize, &PrefixedUlid) -> Result<(), ProblemDetails>,
{
    scope(db, ctx).await?;
    check_batch_enabled(req.batch_enabled)?;
    let intent = req.intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }

    let snapshot = load_review_checked(db, ctx, &req.review_id).await?;
    let initial_placement_epoch = load_org_fence(db, ctx).await?;
    if req.expected_snapshot_digest != snapshot.snapshot_digest {
        return Err(conflict(
            "aifina.bank.selection_snapshot_mismatch",
            "Expected snapshot digest does not match saved selection review",
        ));
    }

    let cand_ids: BTreeSet<&PrefixedUlid> = snapshot.candidates.iter().map(|c| &c.tx_id).collect();
    if let Some(ref explicit) = req.selected_tx_ids {
        for id in explicit {
            if !cand_ids.contains(id) {
                return Err(conflict(
                    "aifina.bank.selection_attach_forbidden",
                    "Cannot attach row outside original review candidates after confirmation",
                ));
            }
        }
    }

    let prop_map = normalize_proposals(&req.current_proposals)?;
    let mut canonical_selected: Option<Vec<&PrefixedUlid>> = req
        .selected_tx_ids
        .as_ref()
        .map(|list| list.iter().collect::<BTreeSet<_>>().into_iter().collect());
    if let Some(ref mut list) = canonical_selected {
        list.sort();
    }
    let intent_digest = jcs_sha256_hex(&(
        SELECTION_ACCEPT_VERSION,
        ctx.org_id.as_str(),
        &req.review_id,
        &req.expected_snapshot_digest,
        canonical_selected,
        &req.current_proposals,
    ))
    .map_err(invalid)?;

    if let Some(mut existing) = load_accept_raw(db, ctx, intent).await? {
        if existing.org_id != ctx.org_id.as_str() || ctx.policy_epoch < existing.policy_epoch {
            return Err(forbidden(
                "Selection accept decision is outside caller scope",
            ));
        }
        if existing.intent_digest != intent_digest {
            return Err(conflict(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with different acceptance payload",
            ));
        }
        existing.replayed = true;
        return Ok(existing);
    }

    let period_rows = load_period_rows(db, ctx, &snapshot.account_id, snapshot.period).await?;
    let selected_filter: Option<BTreeSet<&PrefixedUlid>> = req
        .selected_tx_ids
        .as_ref()
        .map(|list| list.iter().collect());

    let mut items = Vec::with_capacity(snapshot.candidates.len());
    let mut stopped_reason: Option<String> = None;
    let mut idx = 0usize;
    for cand in &snapshot.candidates {
        if selected_filter
            .as_ref()
            .is_some_and(|set| !set.contains(&cand.tx_id))
        {
            continue;
        }
        let prop = prop_map.get(&cand.tx_id).copied();
        if let Some(ref reason) = stopped_reason {
            items.push(SelectionItemDecision {
                item_result_key: format!("{intent}:{}", cand.tx_id),
                tx_id: cand.tx_id.clone(),
                outcome: SelectionRowOutcome::NotStarted,
                reason: Some(reason.clone()),
                snapshot_row_version: cand.row_version,
                current_row_version: prop.map(|p| p.row_version),
                snapshot_article: cand.proposed_article.clone(),
                current_article: prop.and_then(|p| p.proposed_article.clone()),
                suggestion_key: cand.suggestion_key.clone(),
                amount_minor: cand.amount_minor.clone(),
                currency: cand.currency.clone(),
                is_credit: cand.is_credit,
            });
            continue;
        }
        let live_auth = verify_live_row_authority(
            db,
            ctx,
            &snapshot.connection_id,
            &snapshot.account_id,
            &initial_placement_epoch,
        )
        .await;
        if let Err(err) = live_auth.and_then(|()| check_row_authority(idx, &cand.tx_id)) {
            let reason = err.code.clone();
            items.push(SelectionItemDecision {
                item_result_key: format!("{intent}:{}", cand.tx_id),
                tx_id: cand.tx_id.clone(),
                outcome: SelectionRowOutcome::RejectedPermissionRevoked,
                reason: Some(reason.clone()),
                snapshot_row_version: cand.row_version,
                current_row_version: prop.map(|p| p.row_version),
                snapshot_article: cand.proposed_article.clone(),
                current_article: prop.and_then(|p| p.proposed_article.clone()),
                suggestion_key: cand.suggestion_key.clone(),
                amount_minor: cand.amount_minor.clone(),
                currency: cand.currency.clone(),
                is_credit: cand.is_credit,
            });
            stopped_reason = Some(reason);
            continue;
        }
        idx += 1;
        let drift = candidate_drift_reason(cand, period_rows.get(&cand.tx_id), prop)?;
        let (outcome, reason) = match drift {
            None => (SelectionRowOutcome::Accepted, None),
            Some(r) => (SelectionRowOutcome::Stale, Some(r)),
        };
        items.push(SelectionItemDecision {
            item_result_key: format!("{intent}:{}", cand.tx_id),
            tx_id: cand.tx_id.clone(),
            outcome,
            reason,
            snapshot_row_version: cand.row_version,
            current_row_version: prop.map(|p| p.row_version),
            snapshot_article: cand.proposed_article.clone(),
            current_article: prop.and_then(|p| p.proposed_article.clone()),
            suggestion_key: cand.suggestion_key.clone(),
            amount_minor: cand.amount_minor.clone(),
            currency: cand.currency.clone(),
            is_credit: cand.is_credit,
        });
    }

    let mut excl_t = Vec::with_capacity(snapshot.exclusions.len());
    for e in &snapshot.exclusions {
        let minor: i64 = e.amount_minor.parse().map_err(invalid)?;
        excl_t.push((e.currency.as_str(), e.is_credit, minor));
    }
    let exclusions_by_currency = bucket_totals(excl_t.into_iter())?;

    let mut record = SelectionAcceptRecord {
        record_kind: ACCEPT_SEL_KIND.to_owned(),
        version: SELECTION_ACCEPT_VERSION,
        org_id: ctx.org_id.as_str().to_owned(),
        connection_id: snapshot.connection_id,
        review_id: snapshot.review_id,
        snapshot_digest: snapshot.snapshot_digest,
        intent_key: intent.to_owned(),
        intent_digest,
        actor_id: ctx.actor_id.as_str().to_owned(),
        role_id: ctx.active_role_id.clone(),
        policy_epoch: ctx.policy_epoch,
        last_confirmed_version: 1,
        decided_at_ms: req.decided_at_ms,
        stopped_reason,
        items,
        accepted_count: 0,
        stale_count: 0,
        not_started_count: 0,
        accepted_by_currency: BTreeMap::new(),
        stale_by_currency: BTreeMap::new(),
        not_started_by_currency: BTreeMap::new(),
        original_exclusions: snapshot.exclusions,
        exclusions_by_currency,
        replayed: false,
    };
    recompute_summary(&mut record)?;
    persist_accept(db, &record, true).await?;
    Ok(record)
}

/// Read the durable acceptance status for an intent key within the caller's scope.
pub(crate) async fn read_accept_status(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<SelectionAcceptRecord, ProblemDetails> {
    scope(db, ctx).await?;
    let intent = intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let rec = load_accept_raw(db, ctx, intent)
        .await?
        .ok_or_else(|| forbidden("Selection accept decision not found in caller organization"))?;
    if ctx.org_id.as_str() != rec.org_id || ctx.policy_epoch < rec.policy_epoch {
        return Err(forbidden(
            "Selection accept decision is outside caller scope",
        ));
    }
    Ok(rec)
}

/// Dispatch `bank.statements.selection_review.accept` from raw JSON.
pub(crate) async fn accept_command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: AcceptSelectionReviewRequest = serde_json::from_str(raw).map_err(invalid)?;
    let record = accept_selection_review_live(db, ctx, &req).await?;
    encode(&record)
}

/// Dispatch `bank.statements.selection_review.accept.status` from raw JSON.
pub(crate) async fn status_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let req: ReadAcceptStatusRequest = serde_json::from_str(filters).map_err(invalid)?;
    let record = read_accept_status(db, ctx, &req.intent_key).await?;
    encode(&record)
}

#[cfg(test)]
#[path = "selection_accept_tests.rs"]
mod tests;
