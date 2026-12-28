//! Hand off accepted bank statement decisions to the accounting document draft queue.
//!
//! Creates or reuses one B30 `doc_draft_entry` (`status='DRAFT'`, `source='BANK_STATEMENT'`)
//! per accepted `tx_id`, records durable `(intentKey, txId)` queue items and immutable
//! per-movement document link locks in `bnk_sync_job` (`job_kind='STATEMENT'`), persists
//! progress after every link so mid-batch stops resume only missing rows, and never posts
//! journal entries or creates bank payment orders.
use super::{
    StatementStore, draft,
    selection_accept::{SelectionRowOutcome, read_accept_status},
    selection_review::{
        CurrencyBucketTotals, SnapshotExclusion, bucket_totals, conflict, forbidden,
    },
};
use crate::engines::bank::storage::{encode, invalid, optional_row, scope};
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_core::{DocumentId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use aifina_tax::ports::TaxStorePort;

const QUEUE_PREFIX: &str = "post_queue:";
const QUEUE_LINK_PREFIX: &str = "post_queue_link:";
const QUEUE_RECORD_KIND: &str = "STATEMENT_POSTING_QUEUE";
const QUEUE_LINK_KIND: &str = "STATEMENT_POSTING_QUEUE_LINK";
/// Command key for handing off accepted statement decisions into the draft posting queue.
pub(crate) use aifina_treasury::adapters::bank::statement::POSTING_QUEUE_ENQUEUE as POSTING_QUEUE_COMMAND;
/// Query key for reading durable draft-link queue status within caller scope.
pub(crate) use aifina_treasury::adapters::bank::statement::POSTING_QUEUE_STATUS as READ_POSTING_QUEUE_QUERY;
/// Contract version emitted by posting queue records.
pub(crate) const POSTING_QUEUE_VERSION: u32 = 1;

/// Durable outcome recorded for a single accepted statement row in the draft queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum QueueItemStatus {
    Linked,
    NotStarted,
}

/// One durable document-queue link bound to an accepted statement decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PostingQueueItem {
    pub(crate) item_link_key: String,
    pub(crate) tx_id: PrefixedUlid,
    pub(crate) source_accept_intent_key: String,
    pub(crate) source_review_id: PaymentId,
    pub(crate) status: QueueItemStatus,
    pub(crate) reason: Option<String>,
    pub(crate) draft_id: Option<DocumentId>,
    pub(crate) document_revision: Option<i64>,
    pub(crate) document_status: Option<String>,
    pub(crate) journal_entry_id: Option<String>,
    pub(crate) accepted_article: String,
    pub(crate) draft_account_code: Option<String>,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) is_credit: bool,
}

/// Immutable per-movement link guard preventing document replacement under the same key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TxDraftLinkGuard {
    record_kind: String,
    version: u32,
    org_id: String,
    tx_id: PrefixedUlid,
    draft_id: DocumentId,
    document_revision: i64,
    first_accept_intent_key: String,
    first_queue_intent_key: String,
}

/// Request to hand off accepted B54b decisions to the document draft queue.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct EnqueuePostingQueueRequest {
    pub(crate) intent_key: String,
    pub(crate) accept_intent_keys: Vec<String>,
    #[serde(default)]
    pub(crate) selected_tx_ids: Option<Vec<PrefixedUlid>>,
    #[serde(default)]
    pub(crate) expected_draft_ids: BTreeMap<PrefixedUlid, DocumentId>,
    #[serde(default)]
    pub(crate) queue_enabled: Option<bool>,
    pub(crate) queued_at_ms: i64,
}

/// Durable posting-queue record persisted in `bnk_sync_job`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PostingQueueRecord {
    pub(crate) record_kind: String,
    pub(crate) version: u32,
    pub(crate) org_id: String,
    pub(crate) connection_id: PaymentId,
    pub(crate) intent_key: String,
    pub(crate) intent_digest: String,
    pub(crate) accept_intent_keys: Vec<String>,
    pub(crate) actor_id: String,
    pub(crate) role_id: String,
    pub(crate) policy_epoch: u64,
    pub(crate) last_confirmed_version: u64,
    pub(crate) queued_at_ms: i64,
    pub(crate) stopped_reason: Option<String>,
    pub(crate) items: Vec<PostingQueueItem>,
    pub(crate) linked_count: usize,
    pub(crate) open_count: usize,
    pub(crate) linked_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) open_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) open_exclusions: Vec<SnapshotExclusion>,
    pub(crate) exclusions_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    pub(crate) journal_groups_created: usize,
    pub(crate) replayed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadQueueStatusRequest {
    intent_key: String,
}

struct AcceptedCandidate {
    tx_id: PrefixedUlid,
    source_accept_intent_key: String,
    source_review_id: PaymentId,
    accepted_article: String,
    amount_minor: String,
    currency: String,
    is_credit: bool,
}

fn queue_key(intent_key: &str) -> String {
    format!("{QUEUE_PREFIX}{intent_key}")
}

fn tx_link_key(tx_id: &PrefixedUlid) -> String {
    format!("{QUEUE_LINK_PREFIX}{tx_id}")
}

fn require_ability(
    ctx: &TenantCtx,
    ability: &str,
    require_writable: bool,
) -> Result<(), ProblemDetails> {
    let Some(persona) = PersonaId::parse(&ctx.active_role_id) else {
        return Err(forbidden("Active role is not permitted for posting queue"));
    };
    let spec = persona.spec();
    if require_writable && spec.read_only {
        return Err(forbidden(
            "Read-only role cannot hand off decisions to posting queue",
        ));
    }
    let allowed =
        lookup_ability(ability).is_some_and(|a| spec.ability_mask.contains_bit(a.bit_index));
    if !allowed {
        return Err(forbidden(
            "Active role lacks required bank posting queue ability",
        ));
    }
    Ok(())
}

fn check_queue_enabled(enabled: Option<bool>) -> Result<(), ProblemDetails> {
    if enabled == Some(false) {
        return Err(ProblemDetails::from_code(
            "aifina.bank.posting_queue_disabled",
            "Posting queue handoff is disabled; linked drafts and history remain readable",
        )
        .with_status(409));
    }
    Ok(())
}

fn link_conflict(msg: &str) -> ProblemDetails {
    conflict("aifina.bank.document_link_conflict", msg)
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
    tx_id: &PrefixedUlid,
    initial_placement_epoch: &str,
    intent_key: &str,
) -> Result<(), ProblemDetails> {
    require_ability(ctx, "bank.statement.post", true)?;
    let current_epoch = load_org_fence(db, ctx).await?;
    if current_epoch != initial_placement_epoch {
        return Err(revoked("Organization placement epoch changed mid-batch"));
    }
    let tx_ok = optional_row(
        db,
        "SELECT t.id
         FROM bnk_statement_tx t
         JOIN bnk_account a ON a.org_id=t.org_id AND a.id=t.account_id
         JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
         WHERE t.org_id=$1 AND t.id=$2 AND a.connection_id=$3",
        vec![
            ctx.org_id.as_str().into(),
            tx_id.as_str().into(),
            connection_id.as_str().into(),
        ],
    )
    .await?;
    if tx_ok.is_none() {
        return Err(revoked(
            "Statement account or bank connection access revoked mid-batch",
        ));
    }
    if let Some(latest) = load_queue_raw(db, ctx, intent_key).await?
        && ctx.policy_epoch < latest.policy_epoch
    {
        return Err(revoked(
            "Posting queue was resumed under a newer policy epoch",
        ));
    }
    Ok(())
}

fn recompute_summary(record: &mut PostingQueueRecord) -> Result<(), ProblemDetails> {
    let mut linked_t = Vec::new();
    let mut open_t = Vec::new();
    let mut linked_c = 0usize;
    let mut open_c = 0usize;
    for item in &record.items {
        let minor: i64 = item.amount_minor.parse().map_err(invalid)?;
        match item.status {
            QueueItemStatus::Linked => {
                linked_c += 1;
                linked_t.push((item.currency.as_str(), item.is_credit, minor));
            }
            QueueItemStatus::NotStarted => {
                open_c += 1;
                open_t.push((item.currency.as_str(), item.is_credit, minor));
            }
        }
    }
    record.linked_count = linked_c;
    record.open_count = open_c;
    record.linked_by_currency = bucket_totals(linked_t.into_iter())?;
    record.open_by_currency = bucket_totals(open_t.into_iter())?;
    Ok(())
}

async fn load_queue_raw(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<PostingQueueRecord>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![ctx.org_id.as_str().into(), queue_key(intent_key).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("posting queue payload"))?;
    let rec: PostingQueueRecord = serde_json::from_str(raw).map_err(invalid)?;
    if rec.record_kind != QUEUE_RECORD_KIND {
        return Err(invalid("unexpected posting queue record kind"));
    }
    Ok(Some(rec))
}

async fn persist_queue(
    db: &mut impl TaxStorePort,
    rec: &PostingQueueRecord,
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
                queue_key(&rec.intent_key).into(),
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
                queue_key(&rec.intent_key).into(),
            ],
        )
        .await?;
    }
    Ok(())
}

async fn load_tx_link(
    db: &mut impl TaxStorePort,
    org: &str,
    tx_id: &PrefixedUlid,
) -> Result<Option<TxDraftLinkGuard>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org.into(), tx_link_key(tx_id).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("posting queue link payload"))?;
    let guard: TxDraftLinkGuard = serde_json::from_str(raw).map_err(invalid)?;
    if guard.record_kind != QUEUE_LINK_KIND {
        return Err(invalid("unexpected posting queue link record kind"));
    }
    Ok(Some(guard))
}

async fn insert_tx_link(
    db: &mut impl TaxStorePort,
    connection_id: &PaymentId,
    guard: &TxDraftLinkGuard,
) -> Result<(), ProblemDetails> {
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            guard.org_id.as_str().into(),
            PaymentId::generate().as_str().into(),
            connection_id.as_str().into(),
            tx_link_key(&guard.tx_id).into(),
            encode(guard)?.into(),
        ],
    )
    .await?;
    Ok(())
}

async fn load_accepted_candidates(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    accept_intent_keys: &[String],
) -> Result<(PaymentId, Vec<AcceptedCandidate>, Vec<SnapshotExclusion>), ProblemDetails> {
    if accept_intent_keys.is_empty() {
        return Err(invalid("acceptIntentKeys must not be empty").with_status(400));
    }
    let mut connection_id: Option<PaymentId> = None;
    let mut accepted: BTreeMap<PrefixedUlid, AcceptedCandidate> = BTreeMap::new();
    let mut exclusions: BTreeMap<PrefixedUlid, SnapshotExclusion> = BTreeMap::new();
    let mut seen_keys = BTreeSet::new();
    for raw_key in accept_intent_keys {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err(invalid("acceptIntentKeys contains empty key").with_status(400));
        }
        if !seen_keys.insert(key.to_owned()) {
            continue;
        }
        let rec = read_accept_status(db, ctx, key).await?;
        match &connection_id {
            None => connection_id = Some(rec.connection_id.clone()),
            Some(cid) if cid != &rec.connection_id => {
                return Err(conflict(
                    "aifina.bank.selection_conflict",
                    "Accepted batches belong to different bank connections",
                ));
            }
            Some(_) => {}
        }
        for excl in rec.original_exclusions {
            exclusions.entry(excl.tx_id.clone()).or_insert(excl);
        }
        for item in rec.items {
            if item.outcome != SelectionRowOutcome::Accepted {
                continue;
            }
            if let Some(prev) = accepted.get(&item.tx_id) {
                if prev.accepted_article != item.snapshot_article
                    || prev.amount_minor != item.amount_minor
                    || prev.currency != item.currency
                {
                    return Err(conflict(
                        "aifina.bank.selection_conflict",
                        "Conflicting accepted decisions for the same statement transaction",
                    ));
                }
                continue;
            }
            accepted.insert(
                item.tx_id.clone(),
                AcceptedCandidate {
                    tx_id: item.tx_id,
                    source_accept_intent_key: rec.intent_key.clone(),
                    source_review_id: rec.review_id.clone(),
                    accepted_article: item.snapshot_article,
                    amount_minor: item.amount_minor,
                    currency: item.currency,
                    is_credit: item.is_credit,
                },
            );
        }
    }
    let open_exclusions: Vec<SnapshotExclusion> = exclusions
        .into_iter()
        .filter(|(id, _)| !accepted.contains_key(id))
        .map(|(_, e)| e)
        .collect();
    let cid = connection_id.ok_or_else(|| invalid("missing connection id"))?;
    Ok((cid, accepted.into_values().collect(), open_exclusions))
}

async fn verify_existing_link(
    db: &mut impl TaxStorePort,
    org: &str,
    tx_id: &PrefixedUlid,
    recorded_draft: &DocumentId,
    expected: Option<&DocumentId>,
) -> Result<draft::DraftLink, ProblemDetails> {
    if let Some(exp) = expected
        && exp != recorded_draft
    {
        return Err(link_conflict(
            "Requested document key does not match linked draft for statement row",
        ));
    }
    if let Some(guard) = load_tx_link(db, org, tx_id).await?
        && &guard.draft_id != recorded_draft
    {
        return Err(link_conflict(
            "Immutable document link guard disagrees with queued draft",
        ));
    }
    let live = draft::read_draft_link(db, org, tx_id.as_str())
        .await?
        .ok_or_else(|| link_conflict("Previously linked draft is missing"))?;
    if &live.draft_id != recorded_draft {
        return Err(link_conflict(
            "Accounting draft was replaced under an existing statement link",
        ));
    }
    Ok(live)
}

/// Hand off accepted decisions into the draft queue, persisting progress after each link.
///
/// Reuses B30 `draft::categorize` for each missing statement row so existing edited drafts
/// are preserved intact and all B30 lock/shield/ambiguity guards apply. On mid-batch stop,
/// previously linked drafts remain durably persisted and a retry with the same `intent_key`
/// continues only from missing items.
pub(crate) async fn handoff_accepted_to_queue_with_guard<F>(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &EnqueuePostingQueueRequest,
    mut check_row_authority: F,
) -> Result<PostingQueueRecord, ProblemDetails>
where
    F: FnMut(usize, &PrefixedUlid) -> Result<(), ProblemDetails>,
{
    scope(db, ctx).await?;
    require_ability(ctx, "bank.statement.post", true)?;
    check_queue_enabled(req.queue_enabled)?;
    let intent = req.intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }

    let mut canonical_accept_keys: Vec<String> = req
        .accept_intent_keys
        .iter()
        .map(|s| s.trim().to_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    canonical_accept_keys.sort();
    let (connection_id, all_accepted, open_exclusions) =
        load_accepted_candidates(db, ctx, &canonical_accept_keys).await?;
    let accepted_ids: BTreeSet<&PrefixedUlid> = all_accepted.iter().map(|c| &c.tx_id).collect();
    if let Some(ref explicit) = req.selected_tx_ids {
        for id in explicit {
            if !accepted_ids.contains(id) {
                return Err(conflict(
                    "aifina.bank.selection_attach_forbidden",
                    "Cannot queue statement row that was not accepted in B54b",
                ));
            }
        }
    }
    for id in req.expected_draft_ids.keys() {
        if !accepted_ids.contains(id) {
            return Err(conflict(
                "aifina.bank.selection_attach_forbidden",
                "Cannot bind expected document key for an unaccepted row",
            ));
        }
    }
    let selected_filter: Option<BTreeSet<&PrefixedUlid>> =
        req.selected_tx_ids.as_ref().map(|v| v.iter().collect());
    let selected_accepted: Vec<AcceptedCandidate> = all_accepted
        .into_iter()
        .filter(|c| {
            selected_filter
                .as_ref()
                .is_none_or(|s| s.contains(&c.tx_id))
        })
        .collect();
    let mut canonical_selected: Option<Vec<&PrefixedUlid>> = req
        .selected_tx_ids
        .as_ref()
        .map(|v| v.iter().collect::<BTreeSet<_>>().into_iter().collect());
    if let Some(ref mut list) = canonical_selected {
        list.sort();
    }
    let intent_digest = jcs_sha256_hex(&(
        POSTING_QUEUE_VERSION,
        ctx.org_id.as_str(),
        &canonical_accept_keys,
        canonical_selected,
        &req.expected_draft_ids,
    ))
    .map_err(invalid)?;

    let org = ctx.org_id.as_str();
    let initial_placement_epoch = load_org_fence(db, ctx).await?;
    let existing = load_queue_raw(db, ctx, intent).await?;
    let mut epoch_bumped = false;
    let (mut record, mut inserted) = match existing {
        Some(mut rec) => {
            if rec.org_id != org || ctx.policy_epoch < rec.policy_epoch {
                return Err(revoked(
                    "Posting queue record is outside caller scope or superseded by a newer policy epoch",
                ));
            }
            if rec.intent_digest != intent_digest {
                return Err(conflict(
                    "aifina.idempotency.payload_mismatch",
                    "intentKey reused with different posting queue payload or document keys",
                ));
            }
            for item in &rec.items {
                if item.status == QueueItemStatus::Linked {
                    let recorded = item
                        .draft_id
                        .as_ref()
                        .ok_or_else(|| invalid("linked queue item missing draft_id"))?;
                    verify_existing_link(
                        db,
                        org,
                        &item.tx_id,
                        recorded,
                        req.expected_draft_ids.get(&item.tx_id),
                    )
                    .await?;
                }
            }
            if rec.open_count == 0 && rec.stopped_reason.is_none() {
                rec.replayed = true;
                return Ok(rec);
            }
            if ctx.policy_epoch > rec.policy_epoch {
                rec.policy_epoch = ctx.policy_epoch;
                rec.actor_id = ctx.actor_id.as_str().to_owned();
                rec.role_id = ctx.active_role_id.clone();
                epoch_bumped = true;
            }
            rec.replayed = false;
            rec.stopped_reason = None;
            (rec, true)
        }
        None => {
            let mut excl_t = Vec::with_capacity(open_exclusions.len());
            for e in &open_exclusions {
                let minor: i64 = e.amount_minor.parse().map_err(invalid)?;
                excl_t.push((e.currency.as_str(), e.is_credit, minor));
            }
            let exclusions_by_currency = bucket_totals(excl_t.into_iter())?;
            let items: Vec<PostingQueueItem> = selected_accepted
                .iter()
                .map(|c| PostingQueueItem {
                    item_link_key: format!("{intent}:{}", c.tx_id),
                    tx_id: c.tx_id.clone(),
                    source_accept_intent_key: c.source_accept_intent_key.clone(),
                    source_review_id: c.source_review_id.clone(),
                    status: QueueItemStatus::NotStarted,
                    reason: None,
                    draft_id: None,
                    document_revision: None,
                    document_status: None,
                    journal_entry_id: None,
                    accepted_article: c.accepted_article.clone(),
                    draft_account_code: None,
                    amount_minor: c.amount_minor.clone(),
                    currency: c.currency.clone(),
                    is_credit: c.is_credit,
                })
                .collect();
            let mut rec = PostingQueueRecord {
                record_kind: QUEUE_RECORD_KIND.to_owned(),
                version: POSTING_QUEUE_VERSION,
                org_id: org.to_owned(),
                connection_id: connection_id.clone(),
                intent_key: intent.to_owned(),
                intent_digest,
                accept_intent_keys: canonical_accept_keys,
                actor_id: ctx.actor_id.as_str().to_owned(),
                role_id: ctx.active_role_id.clone(),
                policy_epoch: ctx.policy_epoch,
                last_confirmed_version: 0,
                queued_at_ms: req.queued_at_ms,
                stopped_reason: None,
                items,
                linked_count: 0,
                open_count: 0,
                linked_by_currency: BTreeMap::new(),
                open_by_currency: BTreeMap::new(),
                open_exclusions,
                exclusions_by_currency,
                journal_groups_created: 0,
                replayed: false,
            };
            recompute_summary(&mut rec)?;
            (rec, false)
        }
    };

    let mut processed_missing = 0usize;
    let total_items = record.items.len();
    for idx in 0..total_items {
        if record.items[idx].status == QueueItemStatus::Linked {
            continue;
        }
        let tx_id = record.items[idx].tx_id.clone();
        let live_auth = verify_live_row_authority(
            db,
            ctx,
            &connection_id,
            &tx_id,
            &initial_placement_epoch,
            intent,
        )
        .await;
        if let Err(err) = live_auth.and_then(|()| check_row_authority(processed_missing, &tx_id)) {
            let reason = err.code.clone();
            for rem in &mut record.items[idx..] {
                if rem.status != QueueItemStatus::Linked {
                    rem.status = QueueItemStatus::NotStarted;
                    rem.reason = Some(reason.clone());
                }
            }
            record.stopped_reason = Some(reason);
            record.last_confirmed_version += 1;
            recompute_summary(&mut record)?;
            persist_queue(db, &record, !inserted).await?;
            return Ok(record);
        }
        processed_missing += 1;

        let expected = req.expected_draft_ids.get(&tx_id);
        let prior_guard = load_tx_link(db, org, &tx_id).await?;
        if let Some(ref g) = prior_guard
            && let Some(exp) = expected
            && exp != &g.draft_id
        {
            return Err(link_conflict(
                "Requested document key differs from previously locked statement link",
            ));
        }
        if let Some(live_before) = draft::read_draft_link(db, org, tx_id.as_str()).await? {
            if let Some(ref g) = prior_guard
                && live_before.draft_id != g.draft_id
            {
                return Err(link_conflict(
                    "Accounting draft was replaced under an existing statement link",
                ));
            }
            if let Some(exp) = expected
                && &live_before.draft_id != exp
            {
                return Err(link_conflict(
                    "Requested document key differs from existing accounting draft",
                ));
            }
            if live_before.status != "DRAFT" || live_before.journal_entry_id.is_some() {
                return Err(conflict(
                    "aifina.bank.draft_already_posted",
                    "Linked accounting document is already posted and cannot be replaced",
                ));
            }
        }

        // Reuse the real B30 categorize path (locks, shield, IGK, ambiguity check, edit preservation).
        draft::categorize(
            db,
            ctx,
            &json!({"txId": tx_id}).to_string(),
            req.queued_at_ms,
        )
        .await?;
        let live = draft::read_draft_link(db, org, tx_id.as_str())
            .await?
            .ok_or_else(|| invalid("B30 categorize did not persist draft link"))?;
        if let Some(ref g) = prior_guard
            && live.draft_id != g.draft_id
        {
            return Err(link_conflict(
                "Accounting draft changed unexpectedly during B30 handoff",
            ));
        }
        if let Some(exp) = expected
            && &live.draft_id != exp
        {
            return Err(link_conflict(
                "Created accounting draft does not match expected document key",
            ));
        }
        if prior_guard.is_none() {
            let guard = TxDraftLinkGuard {
                record_kind: QUEUE_LINK_KIND.to_owned(),
                version: POSTING_QUEUE_VERSION,
                org_id: org.to_owned(),
                tx_id: tx_id.clone(),
                draft_id: live.draft_id.clone(),
                document_revision: live.revision,
                first_accept_intent_key: record.items[idx].source_accept_intent_key.clone(),
                first_queue_intent_key: intent.to_owned(),
            };
            insert_tx_link(db, &connection_id, &guard).await?;
        }

        let item = &mut record.items[idx];
        item.status = QueueItemStatus::Linked;
        item.reason = None;
        item.draft_id = Some(live.draft_id);
        item.document_revision = Some(live.revision);
        item.document_status = Some(live.status);
        item.journal_entry_id = live.journal_entry_id;
        item.draft_account_code = live
            .proposed_fields
            .get("accountCode")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        record.last_confirmed_version += 1;
        recompute_summary(&mut record)?;
        persist_queue(db, &record, !inserted).await?;
        inserted = true;
        epoch_bumped = false;
    }

    if !inserted || epoch_bumped {
        record.last_confirmed_version += 1;
        recompute_summary(&mut record)?;
        persist_queue(db, &record, !inserted).await?;
    }
    Ok(record)
}

/// Hand off accepted decisions using live database authority checks before every row.
pub(crate) async fn handoff_accepted_to_queue_live(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &EnqueuePostingQueueRequest,
) -> Result<PostingQueueRecord, ProblemDetails> {
    handoff_accepted_to_queue_with_guard(db, ctx, req, |_, _| Ok(())).await
}

/// Read the durable posting queue record for an intent key within caller scope.
pub(crate) async fn read_posting_queue_status(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<PostingQueueRecord, ProblemDetails> {
    scope(db, ctx).await?;
    require_ability(ctx, "bank.statement.read", false)?;
    let intent = intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let rec = load_queue_raw(db, ctx, intent)
        .await?
        .ok_or_else(|| forbidden("Posting queue record not found in caller organization"))?;
    if ctx.org_id.as_str() != rec.org_id || ctx.policy_epoch < rec.policy_epoch {
        return Err(revoked(
            "Posting queue record is outside caller scope or superseded by a newer policy epoch",
        ));
    }
    Ok(rec)
}

/// Dispatch `bank.statements.posting_queue.enqueue` from raw JSON.
pub(crate) async fn enqueue_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: EnqueuePostingQueueRequest = serde_json::from_str(raw).map_err(invalid)?;
    let record = handoff_accepted_to_queue_live(db, ctx, &req).await?;
    encode(&record)
}

/// Dispatch `bank.statements.posting_queue.status` from raw JSON.
pub(crate) async fn status_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let req: ReadQueueStatusRequest = serde_json::from_str(filters).map_err(invalid)?;
    let record = read_posting_queue_status(db, ctx, &req.intent_key).await?;
    encode(&record)
}

#[cfg(test)]
#[path = "posting_queue_tests.rs"]
mod tests;
