//! Immutable, scope-checked selection review snapshot for categorized bank statement rows.
//!
//! Stores review snapshots and idempotency aliases in `bnk_sync_job` (`job_kind='STATEMENT'`)
//! so creating or comparing a review never mutates `bnk_statement_tx`, `doc_draft_entry`,
//! journal entries, or payment orders. Candidate ordering and digests are canonical
//! (`(booking_date, tx_id)`), so visual reordering alone never causes drift.
use super::rows;
use crate::engines::bank::storage::{encode, invalid, optional_row, scope};
use aifina_core::{DateRange, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::dedup::StatementRow;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const REVIEW_PREFIX: &str = "sel_review:";
const REVIEW_INTENT_PREFIX: &str = "sel_review_intent:";
const REVIEW_KIND: &str = "STATEMENT_SELECTION_REVIEW";
const REVIEW_INTENT_KIND: &str = "STATEMENT_SELECTION_REVIEW_INTENT";
/// Command key for creating an immutable selection review snapshot.
pub(crate) const CREATE_REVIEW_COMMAND: &str = "bank.statements.selection_review.create";
/// Query key for comparing a saved selection review against current state.
pub(crate) const COMPARE_REVIEW_QUERY: &str = "bank.statements.selection_review.compare";
/// Contract version emitted by selection review snapshots.
pub(crate) const SELECTION_REVIEW_VERSION: u32 = 1;

/// Caller-supplied proposal for a single persisted statement row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RowProposalInput {
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) row_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) proposed_article: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) suggestion_key: Option<String>,
    #[serde(default)]
    pub(crate) ambiguous: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exclusion_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) currency_code: Option<String>,
}

/// Request to persist a new immutable selection review snapshot from B29 movements.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CreateSelectionReviewRequest {
    pub(crate) connection_id: PaymentId,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) period: DateRange,
    pub(crate) criterion: String,
    pub(crate) intent_key: String,
    pub(crate) proposals: Vec<RowProposalInput>,
    pub(crate) created_at_ms: i64,
}

/// Exact per-currency counts and minor-unit totals (`i128` accumulated, decimal string wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyBucketTotals {
    /// ISO 4217 currency code.
    pub currency: String,
    /// Number of rows aggregated in this bucket.
    pub count: usize,
    /// Total outflow amount in minor units as a decimal string.
    pub outflow_minor: String,
    /// Total inflow amount in minor units as a decimal string.
    pub inflow_minor: String,
}

#[derive(Default)]
struct BucketAcc {
    count: usize,
    outflow: i128,
    inflow: i128,
}

impl BucketAcc {
    fn add(&mut self, is_credit: bool, amount_minor: i64) {
        self.count += 1;
        let amt = i128::from(amount_minor);
        if is_credit {
            self.inflow += amt;
        } else {
            self.outflow += amt;
        }
    }

    fn finish(self, currency: String) -> CurrencyBucketTotals {
        CurrencyBucketTotals {
            currency,
            count: self.count,
            outflow_minor: self.outflow.to_string(),
            inflow_minor: self.inflow.to_string(),
        }
    }
}

/// One unambiguous candidate captured in a selection review snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotCandidate {
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) booking_date: String,
    pub(crate) row_version: u64,
    pub(crate) suggestion_key: String,
    pub(crate) proposed_article: String,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
    pub(crate) econ_fp_sha256: String,
}

/// One row excluded from selection during review, with explicit reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotExclusion {
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) booking_date: String,
    pub(crate) row_version: u64,
    pub(crate) reason: String,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
}

/// Immutable persisted selection review snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectionReviewSnapshot {
    pub(crate) record_kind: String,
    pub(crate) version: u32,
    pub(crate) review_id: PaymentId,
    pub(crate) intent_key: String,
    pub(crate) intent_digest: String,
    pub(crate) snapshot_digest: String,
    pub(crate) org_id: String,
    pub(crate) connection_id: PaymentId,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) period: DateRange,
    pub(crate) criterion: String,
    pub(crate) actor_id: String,
    pub(crate) role_id: String,
    pub(crate) policy_epoch: u64,
    pub(crate) created_at_ms: i64,
    pub(crate) candidates: Vec<SnapshotCandidate>,
    pub(crate) exclusions: Vec<SnapshotExclusion>,
    pub(crate) candidates_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) exclusions_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) total_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) replayed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewIntentAlias {
    record_kind: String,
    intent_key: String,
    intent_digest: String,
    review_id: PaymentId,
}

/// Candidate row that changed or disappeared after the snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DriftedCandidate {
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) reason: String,
    pub(crate) snapshot_row_version: u64,
    pub(crate) current_row_version: Option<u64>,
    pub(crate) snapshot_article: String,
    pub(crate) current_article: Option<String>,
    pub(crate) snapshot_suggestion_key: String,
    pub(crate) current_suggestion_key: Option<String>,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
}

/// Result of comparing a saved selection review against current proposals and DB rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewComparisonReport {
    pub(crate) review_id: PaymentId,
    pub(crate) snapshot_digest: String,
    pub(crate) snapshot_digest_matches: bool,
    pub(crate) order_changed_only: bool,
    pub(crate) auto_expanded: bool,
    pub(crate) unchanged: Vec<SnapshotCandidate>,
    pub(crate) drifted: Vec<DriftedCandidate>,
    pub(crate) original_exclusions: Vec<SnapshotExclusion>,
    pub(crate) new_unreviewed_tx_ids: Vec<PrefixedUlid>,
    pub(crate) unchanged_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) drifted_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) exclusions_by_currency: BTreeMap<String, CurrencyBucketTotals>,
}

pub(super) fn review_key(review_id: &PaymentId) -> String {
    format!("{REVIEW_PREFIX}{review_id}")
}

fn review_intent_key(intent_key: &str) -> String {
    format!("{REVIEW_INTENT_PREFIX}{intent_key}")
}

pub(super) fn forbidden(detail: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.forbidden", detail.to_string()).with_status(403)
}

pub(super) fn conflict(code: &str, detail: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(409)
}

fn verify_review_access(
    ctx: &TenantCtx,
    snapshot: &SelectionReviewSnapshot,
) -> Result<(), ProblemDetails> {
    if ctx.org_id.as_str() != snapshot.org_id {
        return Err(forbidden(
            "Selection review belongs to another organization",
        ));
    }
    if ctx.policy_epoch < snapshot.policy_epoch {
        return Err(forbidden("Selection review policy epoch is not satisfied"));
    }
    Ok(())
}

pub(super) async fn load_review_checked(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    review_id: &PaymentId,
) -> Result<SelectionReviewSnapshot, ProblemDetails> {
    scope(db, ctx).await?;
    let row = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), review_key(review_id).into()],
    )
    .await?
    .ok_or_else(|| forbidden("Selection review not found in caller organization"))?;
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("selection review payload"))?;
    let snapshot: SelectionReviewSnapshot = serde_json::from_str(raw).map_err(invalid)?;
    if snapshot.record_kind != REVIEW_KIND {
        return Err(invalid("unexpected selection review record kind"));
    }
    verify_review_access(ctx, &snapshot)?;
    Ok(snapshot)
}

pub(super) async fn load_period_rows(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    account_id: &PrefixedUlid,
    period: DateRange,
) -> Result<BTreeMap<PrefixedUlid, StatementRow>, ProblemDetails> {
    let all = rows::load(
        db,
        ctx,
        "AND account_id=$2",
        vec![ctx.org_id.as_str().into(), account_id.as_str().into()],
    )
    .await?;
    let mut map = BTreeMap::new();
    for r in all {
        if r.entry.booking_date >= period.start() && r.entry.booking_date <= period.end() {
            map.insert(r.id.clone(), r);
        }
    }
    Ok(map)
}

pub(super) fn bucket_totals<'a>(
    items: impl Iterator<Item = (&'a str, bool, i64)>,
) -> Result<BTreeMap<String, CurrencyBucketTotals>, ProblemDetails> {
    let mut acc: BTreeMap<String, BucketAcc> = BTreeMap::new();
    for (ccy, is_credit, minor) in items {
        if minor < 0 {
            return Err(invalid("negative statement amount in selection review"));
        }
        acc.entry(ccy.to_owned()).or_default().add(is_credit, minor);
    }
    Ok(acc
        .into_iter()
        .map(|(ccy, a)| (ccy.clone(), a.finish(ccy)))
        .collect())
}

fn canonical_snapshot_digest(
    org_id: &str,
    account_id: &PrefixedUlid,
    period: DateRange,
    criterion: &str,
    candidates: &[SnapshotCandidate],
    exclusions: &[SnapshotExclusion],
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        SELECTION_REVIEW_VERSION,
        org_id,
        account_id,
        period,
        criterion,
        candidates,
        exclusions,
    ))
    .map_err(invalid)
}

pub(super) fn normalize_proposals(
    proposals: &[RowProposalInput],
) -> Result<BTreeMap<PrefixedUlid, &RowProposalInput>, ProblemDetails> {
    let mut map = BTreeMap::new();
    for p in proposals {
        if map.insert(p.tx_id.clone(), p).is_some() {
            return Err(invalid("duplicate txId in selection review proposals"));
        }
    }
    Ok(map)
}

pub(super) fn classify_reason(
    row: &StatementRow,
    prop: Option<&RowProposalInput>,
) -> Option<String> {
    if row.expired || !row.needs_posting() || row.entry.amount.minor <= 0 {
        return Some("row_ineligible".to_owned());
    }
    let Some(p) = prop else {
        return Some("missing_proposal".to_owned());
    };
    if let Some(ref ccy) = p.currency_code
        && ccy != row.entry.amount.currency.as_str()
    {
        return Some("currency_mismatch".to_owned());
    }
    if let Some(ref reason) = p.exclusion_reason {
        let trimmed = reason.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if p.ambiguous {
        return Some("ambiguous_suggestion".to_owned());
    }
    let has_article = p
        .proposed_article
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_key = p
        .suggestion_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if !has_article || !has_key {
        return Some("incomplete_proposal".to_owned());
    }
    None
}

/// Build and persist an immutable selection review snapshot without creating drafts or postings.
pub(crate) async fn create_selection_review(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CreateSelectionReviewRequest,
) -> Result<SelectionReviewSnapshot, ProblemDetails> {
    // Check organization/role scope BEFORE reading rows or counting totals.
    scope(db, ctx).await?;
    let criterion = req.criterion.trim();
    if criterion.is_empty() {
        return Err(invalid("criterion must not be empty"));
    }
    let intent = req.intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let account_exists = optional_row(
        db,
        "SELECT id FROM bnk_account WHERE org_id=$1 AND id=$2 AND connection_id=$3",
        vec![
            ctx.org_id.as_str().into(),
            req.account_id.as_str().into(),
            req.connection_id.as_str().into(),
        ],
    )
    .await?;
    if account_exists.is_none() {
        return Err(forbidden("Bank account not found in caller organization"));
    }

    let prop_map = normalize_proposals(&req.proposals)?;
    let period_rows = load_period_rows(db, ctx, &req.account_id, req.period).await?;
    for tx_id in prop_map.keys() {
        if !period_rows.contains_key(tx_id) {
            return Err(forbidden(
                "Proposal references transaction outside account/period scope",
            ));
        }
    }

    let mut ordered_rows: Vec<&StatementRow> = period_rows.values().collect();
    ordered_rows.sort_by(|a, b| (a.entry.booking_date, &a.id).cmp(&(b.entry.booking_date, &b.id)));

    let mut candidates = Vec::new();
    let mut exclusions = Vec::new();
    let mut cand_triples = Vec::new();
    let mut excl_triples = Vec::new();
    let mut all_triples = Vec::new();
    for row in ordered_rows {
        let prop = prop_map.get(&row.id).copied();
        let ccy = row.entry.amount.currency.as_str();
        let minor = row.entry.amount.minor;
        let is_credit = row.entry.is_credit;
        all_triples.push((ccy, is_credit, minor));
        if let Some(reason) = classify_reason(row, prop) {
            let row_version = prop.map_or(1, |p| p.row_version);
            exclusions.push(SnapshotExclusion {
                tx_id: row.id.clone(),
                booking_date: row.entry.booking_date.to_string(),
                row_version,
                reason,
                amount_minor: minor.to_string(),
                currency: ccy.to_owned(),
                is_credit,
            });
            excl_triples.push((ccy, is_credit, minor));
        } else if let Some(p) = prop {
            candidates.push(SnapshotCandidate {
                tx_id: row.id.clone(),
                booking_date: row.entry.booking_date.to_string(),
                row_version: p.row_version,
                suggestion_key: p
                    .suggestion_key
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                proposed_article: p
                    .proposed_article
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                amount_minor: minor.to_string(),
                currency: ccy.to_owned(),
                is_credit,
                econ_fp_sha256: row.econ_fp_sha256.clone(),
            });
            cand_triples.push((ccy, is_credit, minor));
        }
    }

    let org = ctx.org_id.as_str();
    let snapshot_digest = canonical_snapshot_digest(
        org,
        &req.account_id,
        req.period,
        criterion,
        &candidates,
        &exclusions,
    )?;
    let intent_digest = jcs_sha256_hex(&(
        REVIEW_INTENT_KIND,
        org,
        &req.account_id,
        req.period,
        criterion,
        &snapshot_digest,
    ))
    .map_err(invalid)?;

    let i_key = review_intent_key(intent);
    if let Some(existing_row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org.into(), i_key.as_str().into()],
    )
    .await?
    {
        let raw = existing_row
            .get("request_jcs")
            .ok_or_else(|| invalid("review intent alias"))?;
        let alias: ReviewIntentAlias = serde_json::from_str(raw).map_err(invalid)?;
        if alias.intent_digest != intent_digest {
            return Err(conflict(
                "aifina.idempotency.payload_mismatch",
                "intentKey reused with different selection review payload",
            ));
        }
        let mut prev = load_review_checked(db, ctx, &alias.review_id).await?;
        prev.replayed = true;
        return Ok(prev);
    }

    let review_id = PaymentId::generate();
    let snapshot = SelectionReviewSnapshot {
        record_kind: REVIEW_KIND.to_owned(),
        version: SELECTION_REVIEW_VERSION,
        review_id: review_id.clone(),
        intent_key: intent.to_owned(),
        intent_digest: intent_digest.clone(),
        snapshot_digest,
        org_id: org.to_owned(),
        connection_id: req.connection_id.clone(),
        account_id: req.account_id.clone(),
        period: req.period,
        criterion: criterion.to_owned(),
        actor_id: ctx.actor_id.as_str().to_owned(),
        role_id: ctx.active_role_id.clone(),
        policy_epoch: ctx.policy_epoch,
        created_at_ms: req.created_at_ms,
        candidates,
        exclusions,
        candidates_by_currency: bucket_totals(cand_triples.into_iter())?,
        exclusions_by_currency: bucket_totals(excl_triples.into_iter())?,
        total_by_currency: bucket_totals(all_triples.into_iter())?,
        replayed: false,
    };

    let snap_raw = encode(&snapshot)?;
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            org.into(),
            PaymentId::generate().as_str().into(),
            req.connection_id.as_str().into(),
            review_key(&review_id).into(),
            snap_raw.into(),
        ],
    )
    .await?;
    let alias_raw = encode(&ReviewIntentAlias {
        record_kind: REVIEW_INTENT_KIND.to_owned(),
        intent_key: intent.to_owned(),
        intent_digest,
        review_id,
    })?;
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            org.into(),
            PaymentId::generate().as_str().into(),
            req.connection_id.as_str().into(),
            i_key.into(),
            alias_raw.into(),
        ],
    )
    .await?;
    Ok(snapshot)
}

/// Compare an existing review snapshot against current DB rows and proposal state.
///
/// Visual ordering changes alone do not produce drift; newly appearing rows are
/// reported in `new_unreviewed_tx_ids` and never auto-included (`auto_expanded = false`).
pub(crate) async fn compare_selection_review(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    review_id: &PaymentId,
    current_proposals: &[RowProposalInput],
) -> Result<ReviewComparisonReport, ProblemDetails> {
    let snapshot = load_review_checked(db, ctx, review_id).await?;
    let prop_map = normalize_proposals(current_proposals)?;
    let period_rows = load_period_rows(db, ctx, &snapshot.account_id, snapshot.period).await?;

    let mut known_ids: BTreeSet<&PrefixedUlid> = BTreeSet::new();
    let mut unchanged = Vec::new();
    let mut drifted = Vec::new();
    let mut unch_triples: Vec<(&str, bool, i64)> = Vec::new();
    let mut drift_triples: Vec<(&str, bool, i64)> = Vec::new();

    for cand in &snapshot.candidates {
        known_ids.insert(&cand.tx_id);
        let amt_minor: i64 = cand.amount_minor.parse().map_err(invalid)?;
        let Some(live_row) = period_rows.get(&cand.tx_id) else {
            drifted.push(DriftedCandidate {
                tx_id: cand.tx_id.clone(),
                reason: "row_missing".to_owned(),
                snapshot_row_version: cand.row_version,
                current_row_version: None,
                snapshot_article: cand.proposed_article.clone(),
                current_article: None,
                snapshot_suggestion_key: cand.suggestion_key.clone(),
                current_suggestion_key: None,
                amount_minor: cand.amount_minor.clone(),
                currency: cand.currency.clone(),
                is_credit: cand.is_credit,
            });
            drift_triples.push((cand.currency.as_str(), cand.is_credit, amt_minor));
            continue;
        };
        let prop = prop_map.get(&cand.tx_id).copied();
        let fact_changed = live_row.entry.amount.minor != amt_minor
            || live_row.entry.amount.currency.as_str() != cand.currency
            || live_row.entry.is_credit != cand.is_credit
            || live_row.econ_fp_sha256 != cand.econ_fp_sha256;
        let reason = if fact_changed {
            Some("row_fact_changed".to_owned())
        } else if let Some(excl) = classify_reason(live_row, prop) {
            Some(excl)
        } else if let Some(p) = prop {
            if p.row_version != cand.row_version {
                Some("row_version_changed".to_owned())
            } else if p.proposed_article.as_deref().map(str::trim) != Some(&cand.proposed_article) {
                Some("article_changed".to_owned())
            } else if p.suggestion_key.as_deref().map(str::trim) != Some(&cand.suggestion_key) {
                Some("suggestion_key_changed".to_owned())
            } else {
                None
            }
        } else {
            Some("missing_proposal".to_owned())
        };
        if let Some(reason) = reason {
            drifted.push(DriftedCandidate {
                tx_id: cand.tx_id.clone(),
                reason,
                snapshot_row_version: cand.row_version,
                current_row_version: prop.map(|p| p.row_version),
                snapshot_article: cand.proposed_article.clone(),
                current_article: prop.and_then(|p| p.proposed_article.clone()),
                snapshot_suggestion_key: cand.suggestion_key.clone(),
                current_suggestion_key: prop.and_then(|p| p.suggestion_key.clone()),
                amount_minor: cand.amount_minor.clone(),
                currency: cand.currency.clone(),
                is_credit: cand.is_credit,
            });
            drift_triples.push((cand.currency.as_str(), cand.is_credit, amt_minor));
        } else {
            unchanged.push(cand.clone());
            unch_triples.push((cand.currency.as_str(), cand.is_credit, amt_minor));
        }
    }

    let mut excl_triples: Vec<(&str, bool, i64)> = Vec::new();
    for excl in &snapshot.exclusions {
        known_ids.insert(&excl.tx_id);
        let amt_minor: i64 = excl.amount_minor.parse().map_err(invalid)?;
        excl_triples.push((excl.currency.as_str(), excl.is_credit, amt_minor));
    }
    let unchanged_by_currency = bucket_totals(unch_triples.into_iter())?;
    let drifted_by_currency = bucket_totals(drift_triples.into_iter())?;
    let exclusions_by_currency = bucket_totals(excl_triples.into_iter())?;

    let mut new_unreviewed_tx_ids: Vec<PrefixedUlid> = period_rows
        .keys()
        .chain(prop_map.keys())
        .filter(|id| !known_ids.contains(*id))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    new_unreviewed_tx_ids.sort();

    let snap_order: Vec<&PrefixedUlid> = snapshot.candidates.iter().map(|c| &c.tx_id).collect();
    let input_cand_order: Vec<&PrefixedUlid> = current_proposals
        .iter()
        .map(|p| &p.tx_id)
        .filter(|id| snapshot.candidates.iter().any(|c| &c.tx_id == *id))
        .collect();
    let order_changed_only =
        drifted.is_empty() && new_unreviewed_tx_ids.is_empty() && input_cand_order != snap_order;
    let snapshot_digest_matches = drifted.is_empty() && new_unreviewed_tx_ids.is_empty();

    Ok(ReviewComparisonReport {
        review_id: snapshot.review_id,
        snapshot_digest: snapshot.snapshot_digest,
        snapshot_digest_matches,
        order_changed_only,
        auto_expanded: false,
        unchanged,
        drifted,
        original_exclusions: snapshot.exclusions,
        new_unreviewed_tx_ids,
        unchanged_by_currency,
        drifted_by_currency,
        exclusions_by_currency,
    })
}

/// Request payload for `bank.statements.selection_review.compare`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CompareSelectionReviewRequest {
    pub(crate) review_id: PaymentId,
    pub(crate) current_proposals: Vec<RowProposalInput>,
}

/// Dispatch `bank.statements.selection_review.create` from raw JSON.
pub(crate) async fn create_command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: CreateSelectionReviewRequest = serde_json::from_str(raw).map_err(invalid)?;
    let snapshot = create_selection_review(db, ctx, &req).await?;
    encode(&snapshot)
}

/// Dispatch `bank.statements.selection_review.compare` from raw JSON.
pub(crate) async fn compare_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let req: CompareSelectionReviewRequest = serde_json::from_str(filters).map_err(invalid)?;
    let report = compare_selection_review(db, ctx, &req.review_id, &req.current_proposals).await?;
    encode(&report)
}

#[cfg(test)]
#[path = "selection_review_tests.rs"]
mod tests;
