//! Append-only movement-to-source provenance and windowed history projection.
//!
//! Stores per-movement source references outside `bnk_statement_tx` (zero mutation
//! of bank facts or `journal_entry_id`) so replays from files and API polls remain
//! auditable under a single permanent movement ID. Cursors are scoped to
//! `(org_id, actor_id, role_id, policy_epoch, read_sensitive, account_id, period,
//! snapshot_version, filter)` and fail closed on any drift.
use super::rows;
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_core::{DateRange, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::RawBankStatementEntry;
use aifina_tax::ports::TaxStorePort;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// CQRS query key for scoped movement history with source provenance.
pub(crate) const MOVEMENT_HISTORY_QUERY: &str = "bank.statements.movements";

const TX_SRC_PREFIX: &str = "tx_src:";
const TX_SRC_KIND: &str = "STATEMENT_MOVEMENT_SOURCES";
const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 200;

/// One source position linked to a permanent bank statement movement (zero PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovementSourceRef {
    pub(crate) source_kind: String,
    pub(crate) source_ref_id: String,
    pub(crate) source_sha256: String,
    pub(crate) line_index: u32,
    pub(crate) external_entry_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sbp_trx_id: Option<String>,
    pub(crate) booking_date: String,
    pub(crate) is_credit: bool,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    pub(crate) replay: bool,
}

impl MovementSourceRef {
    pub(crate) fn from_entry(
        source_kind: &str,
        source_ref_id: &str,
        source_sha256: &str,
        line_index: u32,
        entry: &RawBankStatementEntry,
        replay: bool,
    ) -> Self {
        Self {
            source_kind: source_kind.to_owned(),
            source_ref_id: source_ref_id.to_owned(),
            source_sha256: source_sha256.to_owned(),
            line_index,
            external_entry_id: entry.external_entry_id.clone(),
            sbp_trx_id: entry.sbp_trx_id.clone(),
            booking_date: entry.booking_date.to_string(),
            is_credit: entry.is_credit,
            amount_minor: entry.amount.minor.to_string(),
            currency: entry.amount.currency.as_str().to_owned(),
            replay,
        }
    }

    fn identity_key(&self) -> (&str, &str, u32, &str) {
        (
            &self.source_kind,
            &self.source_sha256,
            self.line_index,
            &self.external_entry_id,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MovementSourceList {
    record_kind: String,
    tx_id: PrefixedUlid,
    revision: u64,
    sources: Vec<MovementSourceRef>,
}

fn tx_src_key(tx_id: &PrefixedUlid) -> String {
    format!("{TX_SRC_PREFIX}{tx_id}")
}

async fn load_source_list(
    db: &mut impl TaxStorePort,
    org: &str,
    tx_id: &PrefixedUlid,
) -> Result<Option<MovementSourceList>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org.into(), tx_src_key(tx_id).into()],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("movement sources"))?;
    let list: MovementSourceList = serde_json::from_str(raw).map_err(invalid)?;
    if list.record_kind != TX_SRC_KIND {
        return Err(invalid("unexpected movement source record kind"));
    }
    Ok(Some(list))
}

/// Append a source reference to `tx_id` idempotently without mutating the movement.
pub(crate) async fn append_source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection_id: &str,
    tx_id: &PrefixedUlid,
    source: MovementSourceRef,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let key = tx_src_key(tx_id);
    if let Some(mut existing) = load_source_list(db, org, tx_id).await? {
        let dup = existing
            .sources
            .iter()
            .any(|s| s.identity_key() == source.identity_key());
        if dup {
            return Ok(());
        }
        existing.sources.push(source);
        existing.revision = existing
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("source revision overflow"))?;
        let raw = encode(&existing)?;
        db.execute(
            "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
            vec![raw.into(), org.into(), key.into()],
        )
        .await?;
        return Ok(());
    }
    let list = MovementSourceList {
        record_kind: TX_SRC_KIND.to_owned(),
        tx_id: tx_id.clone(),
        revision: 1,
        sources: vec![source],
    };
    let raw = encode(&list)?;
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            org.into(),
            PaymentId::generate().as_str().into(),
            connection_id.into(),
            key.into(),
            raw.into(),
        ],
    )
    .await?;
    Ok(())
}

/// Request payload for `bank.statements.movements`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MovementHistoryRequest {
    pub(crate) account_id: PrefixedUlid,
    pub(crate) period: DateRange,
    #[serde(default)]
    pub(crate) expected_snapshot_version: Option<u64>,
    #[serde(default)]
    pub(crate) cursor: Option<String>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    #[serde(default)]
    pub(crate) focus_tx_id: Option<PrefixedUlid>,
    #[serde(default = "default_true")]
    pub(crate) include_sources: bool,
    #[serde(default)]
    pub(crate) can_read_basis: Option<bool>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorToken {
    binding: String,
    offset: usize,
}

/// One movement row in the scoped lineage history response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovementLineageItem {
    pub(crate) id: PrefixedUlid,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) booking_date: String,
    pub(crate) is_credit: bool,
    pub(crate) amount_minor: String,
    pub(crate) currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) journal_entry_id: Option<String>,
    pub(crate) basis_access_denied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) access_request_hint: Option<String>,
    pub(crate) focus_matched: bool,
    pub(crate) sources_disabled: bool,
    pub(crate) sources: Vec<MovementSourceRef>,
}

/// Paginated movement lineage history pinned to one snapshot version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovementHistoryPage {
    pub(crate) account_id: PrefixedUlid,
    pub(crate) period: DateRange,
    pub(crate) snapshot_version: u64,
    pub(crate) last_confirmed_version: u64,
    pub(crate) total_matching: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) next_cursor: Option<String>,
    pub(crate) has_more: bool,
    pub(crate) sources_disabled: bool,
    pub(crate) items: Vec<MovementLineageItem>,
}

fn page_limit(limit: Option<usize>) -> Result<usize, ProblemDetails> {
    let lim = limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if lim == 0 || lim > MAX_PAGE_LIMIT {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("limit must be between 1 and {MAX_PAGE_LIMIT}"),
        )
        .with_status(422));
    }
    Ok(lim)
}

fn cursor_binding(
    ctx: &TenantCtx,
    req: &MovementHistoryRequest,
    snapshot_version: u64,
    basis_allowed: bool,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        ctx.active_role_id.as_str(),
        ctx.policy_epoch,
        basis_allowed,
        req.account_id.as_str(),
        req.period,
        snapshot_version,
        req.focus_tx_id.as_ref().map(PrefixedUlid::as_str),
        req.include_sources,
    ))
    .map_err(invalid)
}

fn decode_cursor(
    raw: Option<&str>,
    expected_binding: &str,
    snapshot_version: u64,
) -> Result<usize, ProblemDetails> {
    let Some(token) = raw else {
        return Ok(0);
    };
    let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "invalid continuation cursor; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={snapshot_version}"
            ),
        )
        .with_status(409)
    })?;
    let parsed: CursorToken = serde_json::from_slice(&bytes).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "malformed continuation cursor; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={snapshot_version}"
            ),
        )
        .with_status(409)
    })?;
    if parsed.binding != expected_binding {
        return Err(ProblemDetails::from_code(
            "aifina.bank.cursor_scope_mismatch",
            format!(
                "continuation cursor does not match current org, role, account, period, or snapshot; resetCursor=true allowedFilter=DEFAULT lastConfirmedVersion={snapshot_version}"
            ),
        )
        .with_status(409));
    }
    Ok(parsed.offset)
}

fn encode_cursor(binding: &str, offset: usize) -> Result<String, ProblemDetails> {
    let raw = encode(&CursorToken {
        binding: binding.to_owned(),
        offset,
    })?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_bytes()))
}

/// Read windowed movement history with per-movement source references.
pub(crate) async fn query_movement_history(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &MovementHistoryRequest,
) -> Result<MovementHistoryPage, ProblemDetails> {
    DateRange::new(req.period.start(), req.period.end()).map_err(invalid)?;
    let limit = page_limit(req.limit)?;
    let org = ctx.org_id.as_str();
    let acc = req.account_id.as_str();

    // Verify account belongs strictly to the caller's organization.
    let acct = optional_row(
        db,
        "SELECT id FROM bnk_account WHERE org_id=$1 AND id=$2",
        vec![org.into(), acc.into()],
    )
    .await?;
    if acct.is_none() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "account outside organization scope",
        )
        .with_status(403));
    }

    let import_count_row = optional_row(
        db,
        "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM bnk_statement_import WHERE org_id=$1 AND account_id=$2",
        vec![org.into(), acc.into()],
    )
    .await?;
    let import_count: u64 = import_count_row
        .and_then(|r| r.get("cnt").and_then(|v| v.parse().ok()))
        .unwrap_or(0);

    let mut all_rows =
        rows::load(db, ctx, "AND account_id=$2", vec![org.into(), acc.into()]).await?;
    all_rows.sort_by(|a, b| {
        a.entry
            .booking_date
            .cmp(&b.entry.booking_date)
            .then_with(|| a.id.cmp(&b.id))
    });

    // Load source provenance once per row so snapshot_version reflects newly linked sources.
    let mut source_map = BTreeMap::<String, MovementSourceList>::new();
    let mut source_rev_sum = 0u64;
    for r in &all_rows {
        if let Some(list) = load_source_list(db, org, &r.id).await? {
            source_rev_sum = source_rev_sum.saturating_add(list.revision);
            source_map.insert(r.id.as_str().to_owned(), list);
        }
    }

    let tx_count = u64::try_from(all_rows.len()).unwrap_or(u64::MAX);
    let snapshot_version = import_count
        .saturating_add(tx_count)
        .saturating_add(source_rev_sum);

    if let Some(expected) = req.expected_snapshot_version
        && expected != snapshot_version
    {
        return Err(ProblemDetails::from_code(
            "aifina.bank.snapshot_changed",
            format!(
                "statement snapshot changed: expected {expected}, lastConfirmedVersion={snapshot_version} refreshAll=true returnDate={}",
                req.period.start()
            ),
        )
        .with_status(409));
    }

    // Never allow client flag to escalate past server-verified read_sensitive.
    let basis_allowed = ctx.read_sensitive && req.can_read_basis.unwrap_or(true);
    let binding = cursor_binding(ctx, req, snapshot_version, basis_allowed)?;
    let offset = decode_cursor(req.cursor.as_deref(), &binding, snapshot_version)?;

    let filtered: Vec<_> = all_rows
        .into_iter()
        .filter(|r| {
            r.entry.booking_date >= req.period.start() && r.entry.booking_date <= req.period.end()
        })
        .collect();
    let total_matching = filtered.len();
    let end = offset.saturating_add(limit).min(total_matching);
    let slice = if offset < total_matching {
        &filtered[offset..end]
    } else {
        &[]
    };
    let has_more = end < total_matching;
    let next_cursor = if has_more {
        Some(encode_cursor(&binding, end)?)
    } else {
        None
    };

    let items = slice
        .iter()
        .map(|r| {
            let has_basis = r.journal_entry_id.is_some();
            let basis_denied = has_basis && !basis_allowed;
            let sources = if req.include_sources && basis_allowed {
                source_map
                    .get(r.id.as_str())
                    .map(|l| l.sources.clone())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            MovementLineageItem {
                focus_matched: req.focus_tx_id.as_ref() == Some(&r.id),
                id: r.id.clone(),
                account_id: r.scope.account.clone(),
                booking_date: r.entry.booking_date.to_string(),
                is_credit: r.entry.is_credit,
                amount_minor: r.entry.amount.minor.to_string(),
                currency: r.entry.amount.currency.as_str().to_owned(),
                journal_entry_id: if basis_allowed {
                    r.journal_entry_id.as_ref().map(|j| j.as_str().to_owned())
                } else {
                    None
                },
                basis_access_denied: basis_denied,
                access_request_hint: if basis_denied || !basis_allowed {
                    Some("request_basis_access".to_owned())
                } else {
                    None
                },
                sources_disabled: !req.include_sources,
                sources,
            }
        })
        .collect();

    Ok(MovementHistoryPage {
        account_id: req.account_id.clone(),
        period: req.period,
        snapshot_version,
        last_confirmed_version: snapshot_version,
        total_matching,
        next_cursor,
        has_more,
        sources_disabled: !req.include_sources,
        items,
    })
}

/// Dispatch `bank.statements.movements` from the shared bank storage router.
pub(crate) async fn movement_history_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: MovementHistoryRequest = serde_json::from_str(raw).map_err(invalid)?;
    let page = query_movement_history(db, ctx, &req).await?;
    encode(&page)
}

#[cfg(test)]
#[path = "lineage_tests.rs"]
mod tests;
