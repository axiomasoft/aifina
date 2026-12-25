//! SQLite 3.54+ STRICT forward migration (`0019`), WORM provenance persistence, and org-scoped
//! historical readers for `MonthCloseDAG` and `D1`-bound late-document links (`J06c`).

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_schema_gen::month_close_history_tables;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::db_err;
use crate::standalone_db_opener::SqliteOpenError;

const MIGRATION_SAVEPOINT: &str = "aifina_month_close_history_0019";

/// Applies the idempotent `J06a` forward migration (`0019_month_close_history_and_decisions.sql`)
/// atomically inside a savepoint (participating in the caller's `BEGIN IMMEDIATE` transaction when
/// active). Existing `fin_month_close_run` rows are backfilled once as `LEGACY_V1_UNKNOWN` with
/// `NULL` provenance columns — never fabricating editions or budgets.
pub fn apply_month_close_history_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    let err = SqliteOpenError::Backend;
    let sql = month_close_history_tables::upgrade_sql(false).map_err(|e| err(e.to_string()))?;
    let specs = month_close_history_tables::tables();
    conn.execute_batch(&format!("SAVEPOINT {MIGRATION_SAVEPOINT};"))
        .map_err(|e| err(e.to_string()))?;
    let result = (|| -> Result<(), SqliteOpenError> {
        conn.execute_batch(&sql).map_err(|e| err(e.to_string()))?;
        crate::adapters::schema_upgrade::install_cdc_if_enabled(conn, specs.iter().map(|s| s.name))
            .map_err(|e| err(e.to_string()))?;
        let has_fk_violation: bool = conn
            .prepare("PRAGMA foreign_key_check")
            .and_then(|mut q| q.exists([]))
            .map_err(|e| err(e.to_string()))?;
        if has_fk_violation {
            return Err(err(
                "month-close history migration violates foreign key integrity".into(),
            ));
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = conn.execute_batch(&format!(
            "ROLLBACK TO SAVEPOINT {MIGRATION_SAVEPOINT}; RELEASE SAVEPOINT {MIGRATION_SAVEPOINT};"
        ));
        return Err(e);
    }
    conn.execute_batch(&format!("RELEASE SAVEPOINT {MIGRATION_SAVEPOINT};"))
        .map_err(|e| err(e.to_string()))?;
    Ok(())
}

/// Verified `v2` provenance record inserted once per executed/replayed close run.
#[derive(Debug, Clone)]
pub struct ConfirmedAttemptReceiptInput<'a> {
    /// Receipt identifier (`mch_...`).
    pub id: &'a PrefixedUlid,
    /// Associated `fin_month_close_run.id` (`mcr_...`).
    pub close_run_id: &'a PrefixedUlid,
    /// Accounting book (`RSBU` / `MGMT` / `MGMT_ELIM`).
    pub book_code: &'a str,
    /// Posting period (`YYYY-MM`).
    pub posting_period: &'a str,
    /// December year reformation flag.
    pub is_year_reformation: bool,
    /// Unique idempotency / intent key within the org.
    pub intent_key: &'a str,
    /// `sha256:...` digest of confirmation payload excluding `intent_key`.
    pub body_digest: &'a str,
    /// `sha256:...` composite digest covering financial inputs, policy, budget, readiness, and acks.
    pub composite_input_digest: &'a str,
    /// 64-hex financial fingerprint matching `fin_month_close_run.input_fingerprint`.
    pub financial_fingerprint: &'a str,
    /// Confirming actor identifier.
    pub actor_id: &'a str,
    /// Authorization / policy epoch at confirmation time (`>= 1`).
    pub permission_epoch: i64,
    /// Active policy/context version (e.g. `p7`, `p8`).
    pub policy_version: &'a str,
    /// Period lock epoch at confirmation time (`>= 1`).
    pub period_lock_epoch: i64,
    /// Replaced predecessor run ID in the same `(org_id, book_code, posting_period)`.
    pub superseded_run_id: Option<&'a PrefixedUlid>,
    /// Budget revision label bound to this run.
    pub budget_version: &'a str,
    /// ISO 4217 currency code (`RUB`, etc.).
    pub currency_code: &'a str,
    /// Planned budget amount in minor units (`>= 0`).
    pub budget_plan_minor: i64,
    /// Actual budget amount in minor units.
    pub budget_actual_minor: i64,
    /// Verified readiness snapshot digest (`sha256:...`).
    pub readiness_snapshot_digest: &'a str,
    /// Optional JCS array of warning acknowledgements.
    pub warning_acks_jcs: Option<&'a str>,
    /// Canonical JCS object capturing source/pack/policy/budget versions.
    pub source_versions_jcs: &'a str,
    /// Canonical JCS array of emitted close entry IDs.
    pub emitted_entry_ids_jcs: &'a str,
    /// Canonical JCS array of reversed prior close entry IDs.
    pub reversed_entry_ids_jcs: &'a str,
    /// Canonical JCS trial-balance snapshot.
    pub osv_snapshot_jcs: &'a str,
    /// Outcome classification (`EXECUTED_FRESH` / `SUPERSEDED_AND_REEXECUTED` / `NOOP_IDEMPOTENT`).
    pub outcome_kind: &'a str,
    /// Canonical RFC 8785 JCS receipt payload.
    pub receipt_jcs: &'a str,
    /// Recording timestamp (UTC epoch ms).
    pub recorded_at_ms: i64,
}

/// Persists a `CONFIRMED_V2` provenance row inside the caller's org-scoped SQLite transaction.
pub fn record_confirmed_attempt_receipt(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &ConfirmedAttemptReceiptInput<'_>,
) -> Result<(), ProblemDetails> {
    if conn.is_autocommit() {
        return Err(db_err(
            "month-close history write requires an active BEGIN IMMEDIATE transaction",
        ));
    }
    let variance = input
        .budget_actual_minor
        .checked_sub(input.budget_plan_minor)
        .ok_or_else(|| {
            aifina_core::problem_from_code(
                "aifina.ledger.overflow",
                "budget variance exceeds signed 64-bit minor units",
            )
            .with_status(422)
        })?;
    conn.execute(
        "INSERT INTO fin_month_close_attempt_receipt (
            id, org_id, close_run_id, book_code, posting_period, is_year_reformation,
            schema_version, origin_status,
            intent_key, body_digest, composite_input_digest, financial_fingerprint,
            actor_id, permission_epoch, policy_version, period_lock_epoch,
            superseded_run_id, budget_version, currency_code,
            budget_plan_minor, budget_actual_minor, budget_variance_minor,
            readiness_snapshot_digest, warning_acks_jcs, source_versions_jcs,
            emitted_entry_ids_jcs, reversed_entry_ids_jcs, osv_snapshot_jcs,
            outcome_kind, receipt_jcs, recorded_at_ms
        ) VALUES (
            ?1,?2,?3,?4,?5,?6,
            2,'CONFIRMED_V2',
            ?7,?8,?9,?10,
            ?11,?12,?13,?14,
            ?15,?16,?17,
            ?18,?19,?20,
            ?21,?22,?23,
            ?24,?25,?26,
            ?27,?28,?29
        )",
        params![
            input.id.as_str(),
            ctx.org_id.as_str(),
            input.close_run_id.as_str(),
            input.book_code,
            input.posting_period,
            i64::from(input.is_year_reformation),
            input.intent_key,
            input.body_digest,
            input.composite_input_digest,
            input.financial_fingerprint,
            input.actor_id,
            input.permission_epoch,
            input.policy_version,
            input.period_lock_epoch,
            input.superseded_run_id.map(PrefixedUlid::as_str),
            input.budget_version,
            input.currency_code,
            input.budget_plan_minor,
            input.budget_actual_minor,
            variance,
            input.readiness_snapshot_digest,
            input.warning_acks_jcs,
            input.source_versions_jcs,
            input.emitted_entry_ids_jcs,
            input.reversed_entry_ids_jcs,
            input.osv_snapshot_jcs,
            input.outcome_kind,
            input.receipt_jcs,
            input.recorded_at_ms,
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Read-only projection returned by `fin_month_close_history_view`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthCloseHistoryRow {
    /// Close run identifier (`mcr_...`).
    pub close_run_id: String,
    /// Accounting book.
    pub book_code: String,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Lifecycle status (`RUNNING`, `SUCCEEDED`, `SUPERSEDED`, `FAILED_ROLLED_BACK`).
    pub status: String,
    /// Financial input fingerprint.
    pub financial_fingerprint: String,
    /// Predecessor close run ID, if any.
    pub superseded_run_id: Option<String>,
    /// Origin status (`CONFIRMED_V2` or `LEGACY_V1_UNKNOWN`).
    pub origin_status: String,
    /// Schema version (`1` for legacy unknown, `2` for confirmed v2).
    pub schema_version: i64,
    /// Original idempotency key (`None` on legacy rows).
    pub intent_key: Option<String>,
    /// Policy version (`None` on legacy rows).
    pub policy_version: Option<String>,
    /// Budget revision label (`None` on legacy rows).
    pub budget_version: Option<String>,
    /// Budget variance `actual - plan` in minor units (`None` on legacy rows).
    pub budget_variance_minor: Option<i64>,
    /// Readiness snapshot digest (`None` on legacy rows).
    pub readiness_snapshot_digest: Option<String>,
    /// Outcome kind (`None` if no receipt row exists yet).
    pub outcome_kind: Option<String>,
}

fn map_history_row(r: &Row<'_>) -> rusqlite::Result<MonthCloseHistoryRow> {
    Ok(MonthCloseHistoryRow {
        close_run_id: r.get("close_run_id")?,
        book_code: r.get("book_code")?,
        posting_period: r.get("posting_period")?,
        status: r.get("status")?,
        financial_fingerprint: r.get("financial_fingerprint")?,
        superseded_run_id: r.get("superseded_run_id")?,
        origin_status: r.get("origin_status")?,
        schema_version: r.get("schema_version")?,
        intent_key: r.get("intent_key")?,
        policy_version: r.get("policy_version")?,
        budget_version: r.get("budget_version")?,
        budget_variance_minor: r.get("budget_variance_minor")?,
        readiness_snapshot_digest: r.get("readiness_snapshot_digest")?,
        outcome_kind: r.get("outcome_kind")?,
    })
}

const HISTORY_SELECT: &str = "\
SELECT close_run_id, book_code, posting_period, status, financial_fingerprint, \
       superseded_run_id, origin_status, schema_version, intent_key, policy_version, \
       budget_version, budget_variance_minor, readiness_snapshot_digest, outcome_kind \
FROM fin_month_close_history_view";

/// Loads a historical close run by ID scoped strictly to `ctx.org_id`,
/// including runs whose status has transitioned to `SUPERSEDED` and legacy runs.
pub fn load_history_by_run_id(
    conn: &Connection,
    ctx: &TenantCtx,
    close_run_id: &PrefixedUlid,
) -> Result<Option<MonthCloseHistoryRow>, ProblemDetails> {
    let sql = format!("{HISTORY_SELECT} WHERE org_id = ?1 AND close_run_id = ?2");
    conn.query_row(
        &sql,
        params![ctx.org_id.as_str(), close_run_id.as_str()],
        map_history_row,
    )
    .optional()
    .map_err(db_err)
}

/// Loads a historical close receipt by original `intent_key` scoped strictly to `ctx.org_id`.
pub fn load_history_by_intent_key(
    conn: &Connection,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<Option<MonthCloseHistoryRow>, ProblemDetails> {
    let sql = format!("{HISTORY_SELECT} WHERE org_id = ?1 AND intent_key = ?2");
    conn.query_row(
        &sql,
        params![ctx.org_id.as_str(), intent_key],
        map_history_row,
    )
    .optional()
    .map_err(db_err)
}

/// Input for idempotent persistence of a `D1`-bound late-document posting link (`fin_late_doc_posting_link`).
#[derive(Debug, Clone)]
pub struct LateDocPostingLinkInput<'a> {
    /// Link identifier (`mcl_...`).
    pub id: &'a PrefixedUlid,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: &'a str,
    /// Document identifier.
    pub document_id: &'a PrefixedUlid,
    /// External part key (e.g. shift key `shift-S`).
    pub external_part_key: &'a str,
    /// Authorizing `D1` decision ID (`drf_...`).
    pub decision_id: &'a PrefixedUlid,
    /// `sha256:...` digest of the `D1` decision.
    pub decision_digest: &'a str,
    /// Separate posting idempotency key (must differ from `D1`'s `intent_key`).
    pub posting_intent_key: &'a str,
    /// `sha256:...` digest of the posting request body.
    pub body_digest: &'a str,
    /// Sealed `fin_journal_entry.id`.
    pub entry_id: &'a PrefixedUlid,
    /// Sealed `fin_journal_entry.posting_group_id`.
    pub posting_group_id: &'a PrefixedUlid,
    /// Target posting period (`YYYY-MM`).
    pub target_period: &'a str,
    /// Optional associated close run ID (`mcr_...`).
    pub close_run_id: Option<&'a PrefixedUlid>,
    /// Origin label (e.g. `shift_import`).
    pub origin: &'a str,
    /// Reconciliation bridge code.
    pub recon_bridge_code: &'a str,
    /// ISO 4217 currency code.
    pub currency_code: &'a str,
    /// Non-zero net amount in minor units matching `D1`.
    pub net_amount_minor: i64,
    /// Tax-accounting (NU) amount in minor units.
    pub nu_amount_minor: i64,
    /// 64-hex tax pack SHA-256.
    pub pack_sha256: &'a str,
    /// 64-hex rule snapshot hash.
    pub rule_snapshot_hash: &'a str,
    /// Posting timestamp (UTC epoch ms).
    pub posted_at_ms: i64,
}

/// Idempotently binds a late-document posting group to its `D1` decision (`(link_id, replayed)`)
/// inside the caller's active `BEGIN IMMEDIATE` transaction.
pub fn record_late_doc_posting_link(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &LateDocPostingLinkInput<'_>,
) -> Result<(PrefixedUlid, bool), ProblemDetails> {
    if conn.is_autocommit() {
        return Err(db_err(
            "late-document posting link write requires an active BEGIN IMMEDIATE transaction",
        ));
    }
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, body_digest FROM fin_late_doc_posting_link \
             WHERE org_id = ?1 AND posting_intent_key = ?2",
            params![ctx.org_id.as_str(), input.posting_intent_key],
            |r| Ok((r.get("id")?, r.get("body_digest")?)),
        )
        .optional()
        .map_err(db_err)?;
    if let Some((stored_id, stored_digest)) = existing {
        if stored_digest != input.body_digest {
            return Err(aifina_core::problem_from_code(
                "aifina.idempotency.payload_mismatch",
                "reused posting_intent_key carries a different payload",
            )
            .with_status(409));
        }
        let id = PrefixedUlid::parse(&stored_id).map_err(db_err)?;
        return Ok((id, true));
    }
    conn.execute(
        "INSERT INTO fin_late_doc_posting_link \
         (id, org_id, book_code, document_id, external_part_key, decision_id, decision_digest, \
          posting_intent_key, body_digest, entry_id, posting_group_id, target_period, \
          close_run_id, origin, recon_bridge_code, currency_code, net_amount_minor, \
          nu_amount_minor, actor_id, pack_sha256, rule_snapshot_hash, posted_at_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
        params![
            input.id.as_str(),
            ctx.org_id.as_str(),
            input.book_code,
            input.document_id.as_str(),
            input.external_part_key,
            input.decision_id.as_str(),
            input.decision_digest,
            input.posting_intent_key,
            input.body_digest,
            input.entry_id.as_str(),
            input.posting_group_id.as_str(),
            input.target_period,
            input.close_run_id.map(PrefixedUlid::as_str),
            input.origin,
            input.recon_bridge_code,
            input.currency_code,
            input.net_amount_minor,
            input.nu_amount_minor,
            ctx.actor_id.as_str(),
            input.pack_sha256,
            input.rule_snapshot_hash,
            input.posted_at_ms,
        ],
    )
    .map_err(db_err)?;
    Ok((input.id.clone(), false))
}
