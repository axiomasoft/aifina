//! Append-only human article revisions for bank statement transactions.
//!
//! Stored separately from `bnk_statement_tx` and `doc_draft_entry` in `bnk_sync_job`
//! (`state='DONE'`, `request_key='tx_art:{tx_id}'`) so correcting an article preserves
//! every prior revision, author, role, and version without mutating bank facts or
//! creating a side-effect accounting draft (Z116 / Z118).
use super::{StatementStore, dispute, rows};
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_core::{ActorId, OrgId, PaymentId, ProblemDetails, TenantCtx};
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const RECORD_KIND: &str = "STATEMENT_ARTICLE_REVISIONS";
const KEY_PREFIX: &str = "tx_art:";

pub(crate) use aifina_treasury::adapters::bank::statement::ARTICLE_REVISE as REVISE_COMMAND;

/// One persisted human-authored article revision (`BankArticleRevision` on wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArticleRevision {
    pub(crate) version: u32,
    pub(crate) article_code: String,
    pub(crate) article_label: String,
    pub(crate) author_id: ActorId,
    pub(crate) role_id: String,
    pub(crate) recorded_at: String,
    pub(crate) recorded_at_ms: i64,
    pub(crate) reason: String,
    pub(crate) confirmed_by_core: bool,
}

/// Append-only history record stored per statement transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArticleHistory {
    pub(crate) record_kind: String,
    pub(crate) org_id: OrgId,
    pub(crate) tx_id: PaymentId,
    pub(crate) current_version: u32,
    pub(crate) revisions: Vec<ArticleRevision>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReviseRequest {
    tx_id: PaymentId,
    expected_version: u32,
    article_code: String,
    article_label: String,
    reason: String,
}

fn storage_key(tx_id: &str) -> String {
    format!("{KEY_PREFIX}{tx_id}")
}

fn bad_payload(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.into()).with_status(422)
}

/// Load all persisted article histories for the organization in one query.
pub(super) async fn load_all(
    db: &mut impl TaxStorePort,
    org_id: &str,
) -> Result<BTreeMap<String, ArticleHistory>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT request_key,request_jcs FROM bnk_sync_job
             WHERE org_id=$1 AND job_kind='STATEMENT' AND request_key LIKE 'tx_art:%'",
            vec![org_id.into()],
        )
        .await?;
    let mut out = BTreeMap::new();
    for r in rows {
        let Some(raw) = r.get("request_jcs") else {
            continue;
        };
        let hist: ArticleHistory = serde_json::from_str(raw).map_err(invalid)?;
        if hist.record_kind == RECORD_KIND && hist.org_id.as_str() == org_id {
            out.insert(hist.tx_id.as_str().to_owned(), hist);
        }
    }
    Ok(out)
}

/// Load a single transaction's persisted article history within `org_id`.
pub(crate) async fn read_history(
    db: &mut impl TaxStorePort,
    org_id: &str,
    tx_id: &str,
) -> Result<Option<ArticleHistory>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job
         WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org_id.into(), storage_key(tx_id).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row.get("request_jcs").ok_or_else(|| invalid("article"))?;
    let hist: ArticleHistory = serde_json::from_str(raw).map_err(invalid)?;
    if hist.record_kind != RECORD_KIND || hist.org_id.as_str() != org_id {
        return Ok(None);
    }
    Ok(Some(hist))
}

/// Append a validated human-authored article revision with optimistic locking and period check.
pub(crate) async fn revise_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    dispute::require_ability(ctx, "bank.statement.post", true)?;
    let req: ReviseRequest = serde_json::from_str(raw).map_err(invalid)?;
    let code = req.article_code.trim();
    let label = req.article_label.trim();
    let reason = req.reason.trim();
    if code.is_empty() || code.len() > 128 {
        return Err(bad_payload("articleCode must be 1..=128 bytes"));
    }
    if label.is_empty() || label.len() > 256 {
        return Err(bad_payload("articleLabel must be 1..=256 bytes"));
    }
    if reason.is_empty() || reason.len() > 1024 {
        return Err(bad_payload("reason must be 1..=1024 bytes"));
    }
    let org = ctx.org_id.as_str();
    let tx_id = req.tx_id.as_str();
    db.lock(org, tx_id).await?;
    let row = rows::load(db, ctx, "AND id=$2", vec![org.into(), tx_id.into()])
        .await?
        .pop()
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.bank.not_found",
                "statement transaction not found in organization scope",
            )
            .with_status(404)
        })?;
    dispute::check_period_open(db, org, row.entry.booking_date).await?;

    let existing = read_history(db, org, tx_id).await?;
    let mut history = existing.clone().unwrap_or_else(|| ArticleHistory {
        record_kind: RECORD_KIND.to_owned(),
        org_id: ctx.org_id.clone(),
        tx_id: req.tx_id.clone(),
        current_version: 0,
        revisions: Vec::new(),
    });
    if req.expected_version != history.current_version {
        let last = history.revisions.last();
        return Err(ProblemDetails::from_code(
            "aifina.bank.article_version_conflict",
            json!({
                "expectedVersion": req.expected_version,
                "currentVersion": history.current_version,
                "lastArticleCode": last.map(|r| r.article_code.as_str()),
                "lastAuthorId": last.map(|r| &r.author_id),
                "lastRoleId": last.map(|r| r.role_id.as_str()),
                "incomingArticleCode": code,
            })
            .to_string(),
        )
        .with_status(409));
    }
    let next_ver = history
        .current_version
        .checked_add(1)
        .ok_or_else(|| invalid("article version overflow"))?;
    history.revisions.push(ArticleRevision {
        version: next_ver,
        article_code: code.to_owned(),
        article_label: label.to_owned(),
        author_id: ctx.actor_id.clone(),
        role_id: ctx.active_role_id.clone(),
        recorded_at: row.entry.booking_date.to_string(),
        recorded_at_ms: now_ms,
        reason: reason.to_owned(),
        confirmed_by_core: true,
    });
    history.current_version = next_ver;
    let encoded = encode(&history)?;
    let key = storage_key(tx_id);
    if existing.is_some() {
        let changed = db
            .execute(
                "UPDATE bnk_sync_job SET request_jcs=$1
                 WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
                vec![encoded.into(), org.into(), key.into()],
            )
            .await?;
        if changed != 1 {
            return Err(invalid("article revision update"));
        }
    } else {
        let conn_id = optional_row(
            db,
            "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND id=$2",
            vec![org.into(), row.scope.account.as_str().into()],
        )
        .await?
        .and_then(|mut r| r.remove("connection_id"))
        .ok_or_else(|| invalid("missing bank account connection"))?;
        db.execute(
            "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
             VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
            vec![
                org.into(),
                PaymentId::generate().as_str().into(),
                conn_id.into(),
                key.into(),
                encoded.into(),
            ],
        )
        .await?;
    }
    encode(&history)
}
