//! PostgreSQL 19 transactional persistence and idempotent replay for separated `D1`
//! late-document date decisions and decision-bound posting groups (`J11a`).
//!
//! Enforces:
//! - Single active `D1` decision per `(org_id, book_code, document_id, external_part_key)` under
//!   advisory transaction locks (matching `02_transitions.sql` period lock keys).
//! - Atomic persistence of `fin_late_doc_date_decision` + `cmd_receipt` in one transaction with
//!   **zero** journal entries or posting groups emitted before separate confirmation.
//! - Real `LateDocumentDecisionRepository` implementation over `PgPeriodRoutingRepo`, delegating
//!   to `aifina_ledger::application::periods::late_posting_by_decision`.
//! - Safe rollback gate (`LateDecisionIntakeGate::Closed`) keeping reads available while refusing
//!   new `D1` decisions and new postings with `503`.

use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ledger::application::periods::late_posting_by_decision::{
    LateDocumentPostingOutcome, PostLateDocumentByDecisionCommand,
    post_late_document_with_decision, read_late_posting_by_external_part,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::periods::late_date_decision::{
    LateDateDecisionOutcome, LateDateDecisionPermissions, LateDateDecisionRefusal,
    LateDateResolution, LateDocumentDateDecisionCommand, LateDocumentDateDecisionReceipt,
    evaluate_date_decision,
};
use aifina_ledger::domain::periods::late_posting_receipt::LateDocumentPostingByDecisionReceipt;
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_ledger::ports::periods::{LateDocumentDecisionRepository, PinnedPolicyRepository};
use sqlx::{PgConnection, Row};

use super::db_err;
use super::routing::PgPeriodRoutingRepo;
use crate::adapters::month_close::{
    LateDocDateDecisionInput, LateDocPostingLinkInput, record_late_doc_date_decision,
    record_late_doc_posting_link,
};

/// Command type recorded in `public.cmd_receipt` for a separated `D1` date decision.
pub const LATE_DOC_DECIDE_CMD: &str = "ledger.period.late_doc.decide_date";
/// Command type recorded in `public.cmd_receipt` for decision-bound late-document posting.
pub const LATE_DOC_POST_CMD: &str = "ledger.period.late_doc.post_by_decision";

/// Rollback intake gate for `D1` decisions and decision-bound late postings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LateDecisionIntakeGate {
    /// Normal operation: writes and reads permitted under normal authorization.
    Open,
    /// Rollback mode: new writes fail closed (`503`) while compatible reads remain available.
    Closed,
}

fn ensure_sha256_prefix(digest: &str) -> String {
    if digest.starts_with("sha256:") {
        digest.to_owned()
    } else {
        format!("sha256:{digest}")
    }
}

fn strip_sha256_prefix(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap_or(digest)
}

fn month_key(date: BusinessDate) -> String {
    let s = date.to_string();
    s.get(..7).unwrap_or(&s).to_owned()
}

fn resolution_sql(r: LateDateResolution) -> &'static str {
    match r {
        LateDateResolution::AdmitOriginalPeriod => "admit_original_period",
        LateDateResolution::RedirectOpenPeriod => "redirect_open_period",
        LateDateResolution::RequireReopen => "require_reopen",
        LateDateResolution::RejectToMethodologist => "reject_to_methodologist",
    }
}

fn disabled_err() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ledger.late_decisions_disabled",
        "new D1 late-document decisions and postings are temporarily disabled; existing receipts remain readable",
    )
    .with_status(503)
}

fn source_access_revoked() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ledger.source_access_revoked",
        "source access revoked; late-document decision and posting details are closed",
    )
    .with_status(403)
}

fn refuse_problem(problem: ProblemDetails) -> LateDateDecisionRefusal {
    LateDateDecisionRefusal {
        problem,
        handoff: None,
    }
}

async fn lock_period(
    conn: &mut PgConnection,
    org_id: &str,
    book: BookScope,
    period: &str,
) -> Result<(), ProblemDetails> {
    // Matches the exact advisory lock key in `sql/periods/02_transitions.sql`.
    let key = format!("{org_id}:period:{}:{period}", book.as_str());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

async fn lock_external_part(
    conn: &mut PgConnection,
    org_id: &str,
    book: BookScope,
    document_id: &str,
    external_part_key: &str,
) -> Result<(), ProblemDetails> {
    let key = format!(
        "d1:{org_id}:{}:{document_id}:{external_part_key}",
        book.as_str()
    );
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&key)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    Ok(())
}

async fn insert_cmd_receipt(
    conn: &mut PgConnection,
    org_id: &str,
    command_type: &str,
    idempotency_key: &str,
    payload_sha256: &str,
    result_jcs: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let receipt_id = PrefixedUlid::generate("rcp").map_err(db_err)?;
    let raw_hex = strip_sha256_prefix(payload_sha256);
    sqlx::query(
        "INSERT INTO public.cmd_receipt \
         (id, org_id, command_type, idempotency_key, payload_sha256, status, status_code, \
          result_json, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'COMPLETED', 200, $6, $7, $7)",
    )
    .bind(receipt_id.as_str())
    .bind(org_id)
    .bind(command_type)
    .bind(idempotency_key)
    .bind(raw_hex)
    .bind(result_jcs)
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn fetch_decision_receipt_by_sql(
    conn: &mut PgConnection,
    sql: &'static str,
    org_id: &str,
    b2: &str,
    b3: Option<&str>,
    b4: Option<&str>,
) -> Result<Option<LateDocumentDateDecisionReceipt>, ProblemDetails> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(org_id).bind(b2);
    if let Some(v) = b3 {
        q = q.bind(v);
    }
    if let Some(v) = b4 {
        q = q.bind(v);
    }
    let Some(row) = q.fetch_optional(&mut *conn).await.map_err(db_err)? else {
        return Ok(None);
    };
    let stored_digest: String = row.try_get("decision_digest").map_err(db_err)?;
    let result_json: Option<String> = row.try_get("result_json").map_err(db_err)?;
    let Some(raw) = result_json else {
        return Err(db_err(
            "D1 decision row missing matching cmd_receipt; cannot fabricate period_state_at_decision",
        ));
    };
    let receipt: LateDocumentDateDecisionReceipt = serde_json::from_str(&raw).map_err(db_err)?;
    if receipt.org_id != org_id || ensure_sha256_prefix(&receipt.decision_digest) != stored_digest {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.date_decision_digest_mismatch",
            "stored cmd_receipt does not match fin_late_doc_date_decision digest or org",
        )
        .with_status(409));
    }
    receipt.verify_does_not_confirm_group()?;
    Ok(Some(receipt))
}

const DECISION_BY_ID_SQL: &str = "\
SELECT d.decision_digest, c.result_json \
FROM public.fin_late_doc_date_decision d \
LEFT JOIN public.cmd_receipt c \
  ON c.org_id = d.org_id AND c.idempotency_key = d.intent_key \
 AND c.command_type = 'ledger.period.late_doc.decide_date' \
WHERE d.org_id = $1 AND d.id = $2";

const DECISION_BY_INTENT_SQL: &str = "\
SELECT d.decision_digest, c.result_json \
FROM public.fin_late_doc_date_decision d \
LEFT JOIN public.cmd_receipt c \
  ON c.org_id = d.org_id AND c.idempotency_key = d.intent_key \
 AND c.command_type = 'ledger.period.late_doc.decide_date' \
WHERE d.org_id = $1 AND d.intent_key = $2";

const DECISION_BY_PART_SQL: &str = "\
SELECT d.decision_digest, c.result_json \
FROM public.fin_late_doc_date_decision d \
LEFT JOIN public.cmd_receipt c \
  ON c.org_id = d.org_id AND c.idempotency_key = d.intent_key \
 AND c.command_type = 'ledger.period.late_doc.decide_date' \
WHERE d.org_id = $1 AND d.book_code = $2 AND d.document_id = $3 AND d.external_part_key = $4 \
ORDER BY d.decided_at_ms DESC, d.id DESC LIMIT 1";

async fn fetch_posting_receipt_by_sql(
    conn: &mut PgConnection,
    sql: &'static str,
    org_id: &str,
    b2: &str,
    b3: Option<&str>,
) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(org_id).bind(b2);
    if let Some(v) = b3 {
        q = q.bind(v);
    }
    let Some(row) = q.fetch_optional(&mut *conn).await.map_err(db_err)? else {
        return Ok(None);
    };
    let stored_entry: String = row.try_get("entry_id").map_err(db_err)?;
    let stored_group: String = row.try_get("posting_group_id").map_err(db_err)?;
    let result_json: Option<String> = row.try_get("result_json").map_err(db_err)?;
    let Some(raw) = result_json else {
        return Err(db_err(
            "late posting link missing matching cmd_receipt payload",
        ));
    };
    let receipt: LateDocumentPostingByDecisionReceipt =
        serde_json::from_str(&raw).map_err(db_err)?;
    if receipt.org_id != org_id
        || receipt.entry_id.as_str() != stored_entry
        || receipt.posting_group_id.as_str() != stored_group
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.late_posting_mismatch",
            "stored cmd_receipt does not match fin_late_doc_posting_link identity",
        )
        .with_status(409));
    }
    Ok(Some(receipt))
}

const POSTING_BY_INTENT_SQL: &str = "\
SELECT l.entry_id, l.posting_group_id, c.result_json \
FROM public.fin_late_doc_posting_link l \
LEFT JOIN public.cmd_receipt c \
  ON c.org_id = l.org_id AND c.idempotency_key = l.posting_intent_key \
 AND c.command_type = 'ledger.period.late_doc.post_by_decision' \
WHERE l.org_id = $1 AND l.posting_intent_key = $2";

const POSTING_BY_PART_SQL: &str = "\
SELECT l.entry_id, l.posting_group_id, c.result_json \
FROM public.fin_late_doc_posting_link l \
LEFT JOIN public.cmd_receipt c \
  ON c.org_id = l.org_id AND c.idempotency_key = l.posting_intent_key \
 AND c.command_type = 'ledger.period.late_doc.post_by_decision' \
WHERE l.org_id = $1 AND l.book_code = $2 AND l.external_part_key = $3 \
ORDER BY l.posted_at_ms DESC, l.id DESC LIMIT 1";

impl LateDocumentDecisionRepository for PgPeriodRoutingRepo<'_> {
    async fn load_date_decision(
        &mut self,
        decision_id: &PrefixedUlid,
    ) -> Result<Option<LateDocumentDateDecisionReceipt>, ProblemDetails> {
        fetch_decision_receipt_by_sql(
            self.conn,
            DECISION_BY_ID_SQL,
            self.ctx.org_id.as_str(),
            decision_id.as_str(),
            None,
            None,
        )
        .await
    }

    async fn find_late_posting_by_intent_key(
        &mut self,
        org_id: &str,
        posting_intent_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
        if org_id != self.ctx.org_id.as_str() {
            return Ok(None);
        }
        fetch_posting_receipt_by_sql(
            self.conn,
            POSTING_BY_INTENT_SQL,
            org_id,
            posting_intent_key,
            None,
        )
        .await
    }

    async fn find_late_posting_by_external_part(
        &mut self,
        org_id: &str,
        book_code: BookScope,
        external_part_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
        if org_id != self.ctx.org_id.as_str() {
            return Ok(None);
        }
        fetch_posting_receipt_by_sql(
            self.conn,
            POSTING_BY_PART_SQL,
            org_id,
            book_code.as_str(),
            Some(external_part_key),
        )
        .await
    }

    async fn record_late_posting_receipt(
        &mut self,
        receipt: &LateDocumentPostingByDecisionReceipt,
    ) -> Result<(), ProblemDetails> {
        let link_id = PrefixedUlid::generate("mcl").map_err(db_err)?;
        let doc_id = PrefixedUlid::parse(receipt.document_id.as_str()).map_err(db_err)?;
        let entry_id = PrefixedUlid::parse(receipt.entry_id.as_str()).map_err(db_err)?;
        let group_id = PrefixedUlid::parse(receipt.posting_group_id.as_str()).map_err(db_err)?;
        let decision_digest = ensure_sha256_prefix(&receipt.decision_digest);
        let body_digest = ensure_sha256_prefix(&receipt.body_digest);
        let (_id, _replayed) = record_late_doc_posting_link(
            self.conn,
            self.ctx,
            &LateDocPostingLinkInput {
                id: &link_id,
                book_code: receipt.book_code.as_str(),
                document_id: &doc_id,
                external_part_key: &receipt.external_part_key,
                decision_id: &receipt.decision_id,
                decision_digest: &decision_digest,
                posting_intent_key: &receipt.posting_intent_key,
                body_digest: &body_digest,
                entry_id: &entry_id,
                posting_group_id: &group_id,
                target_period: &receipt.target_period,
                close_run_id: None,
                origin: &format!("{:?}", receipt.origin),
                recon_bridge_code: &format!("{:?}", receipt.recon_bridge_code),
                currency_code: receipt.net_amount.currency.as_str(),
                net_amount_minor: receipt.net_amount.minor,
                nu_amount_minor: receipt.nu_amount.minor,
                pack_sha256: &receipt.pack_sha256,
                rule_snapshot_hash: &receipt.rule_snapshot_hash,
                posted_at_ms: receipt.posted_at_ms,
            },
        )
        .await?;
        let jcs = receipt.to_jcs()?;
        insert_cmd_receipt(
            self.conn,
            &receipt.org_id,
            LATE_DOC_POST_CMD,
            &receipt.posting_intent_key,
            &receipt.body_digest,
            &jcs,
            receipt.posted_at_ms,
        )
        .await?;
        Ok(())
    }
}

/// Records a separated `D1` late-document date decision and its `cmd_receipt` atomically in one
/// PG19 transaction, independent of any month-close run. Never emits a journal entry or posting group.
#[expect(
    clippy::too_many_arguments,
    reason = "transactional D1 entry point takes explicit intake gate, permissions, policy version, open date, command, and timestamp"
)]
pub async fn execute_record_late_date_decision_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    intake_gate: LateDecisionIntakeGate,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    first_open_date: BusinessDate,
    cmd: LateDocumentDateDecisionCommand,
    now_ms: i64,
) -> Result<LateDateDecisionOutcome, LateDateDecisionRefusal> {
    if intake_gate == LateDecisionIntakeGate::Closed {
        return Err(refuse_problem(disabled_err()));
    }
    let org = ctx.org_id.as_str();
    let econ_month = month_key(cmd.economic_date);
    lock_period(conn, org, cmd.book_code, &econ_month)
        .await
        .map_err(refuse_problem)?;
    lock_external_part(
        conn,
        org,
        cmd.book_code,
        cmd.document_id.as_str(),
        &cmd.external_part_key,
    )
    .await
    .map_err(refuse_problem)?;

    let existing_by_key = fetch_decision_receipt_by_sql(
        conn,
        DECISION_BY_INTENT_SQL,
        org,
        &cmd.intent_key,
        None,
        None,
    )
    .await
    .map_err(refuse_problem)?;
    let existing_for_part = fetch_decision_receipt_by_sql(
        conn,
        DECISION_BY_PART_SQL,
        org,
        cmd.book_code.as_str(),
        Some(cmd.document_id.as_str()),
        Some(&cmd.external_part_key),
    )
    .await
    .map_err(refuse_problem)?;

    let (current_state, current_epoch) = {
        let mut repo = PgPeriodRoutingRepo::new(conn, ctx, now_ms, String::new(), &cmd.intent_key);
        repo.read_book_period_state(cmd.book_code, &econ_month)
            .await
            .map_err(refuse_problem)?
    };

    let outcome = evaluate_date_decision(
        &cmd,
        org,
        ctx.actor_id.as_str(),
        permissions,
        current_policy_version,
        current_state,
        current_epoch,
        first_open_date,
        existing_by_key.as_ref(),
        existing_for_part.as_ref(),
        now_ms,
    )?;

    if let LateDateDecisionOutcome::Recorded { ref receipt } = outcome {
        receipt
            .verify_does_not_confirm_group()
            .map_err(refuse_problem)?;
        let doc_id = PrefixedUlid::parse(receipt.document_id.as_str())
            .map_err(|e| refuse_problem(db_err(e)))?;
        let reopen_id = cmd
            .reopen_approval_id
            .as_ref()
            .map(|id| PrefixedUlid::parse(id.as_str()))
            .transpose()
            .map_err(|e| refuse_problem(db_err(e)))?;
        let econ_s = receipt.economic_date.to_string();
        let recv_s = receipt.received_on.to_string();
        let sel_s = receipt.selected_date.to_string();
        let (_id, replayed) = record_late_doc_date_decision(
            conn,
            ctx,
            &LateDocDateDecisionInput {
                id: &receipt.decision_id,
                book_code: receipt.book_code.as_str(),
                document_id: &doc_id,
                external_part_key: &receipt.external_part_key,
                economic_date: &econ_s,
                received_on: &recv_s,
                selected_date: &sel_s,
                target_period: &receipt.target_period,
                intent_key: &receipt.intent_key,
                body_digest: &receipt.body_digest,
                policy_version: &receipt.policy_version,
                reason: &receipt.reason,
                expected_period_epoch: receipt.bound_period_epoch,
                expected_document_version: &receipt.expected_document_version,
                currency_code: receipt.amount.currency.as_str(),
                amount_minor: receipt.amount.minor,
                resolution: resolution_sql(receipt.resolution),
                reopen_approval_id: reopen_id.as_ref(),
                decision_digest: &receipt.decision_digest,
                decided_at_ms: receipt.decided_at_ms,
            },
        )
        .await
        .map_err(refuse_problem)?;
        if !replayed {
            let jcs = receipt.to_jcs().map_err(refuse_problem)?;
            insert_cmd_receipt(
                conn,
                org,
                LATE_DOC_DECIDE_CMD,
                &receipt.intent_key,
                &receipt.body_digest,
                &jcs,
                receipt.decided_at_ms,
            )
            .await
            .map_err(refuse_problem)?;
        }
    }

    Ok(outcome)
}

/// Posts a late document strictly along a stored `D1` decision under advisory locks, atomically
/// sealing the journal group, `fin_late_doc_posting_link`, and `cmd_receipt` in one transaction.
pub async fn execute_post_late_document_with_decision_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    intake_gate: LateDecisionIntakeGate,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    cmd: PostLateDocumentByDecisionCommand,
    now_ms: i64,
) -> Result<LateDocumentPostingOutcome, LateDateDecisionRefusal> {
    if intake_gate == LateDecisionIntakeGate::Closed {
        return Err(refuse_problem(disabled_err()));
    }
    let org = ctx.org_id.as_str();
    let book = cmd.decision_cmd.book_code;
    let econ_month = month_key(cmd.economic_date);
    let open_month = month_key(cmd.first_open_date);
    if open_month < econ_month {
        lock_period(conn, org, book, &open_month)
            .await
            .map_err(refuse_problem)?;
        lock_period(conn, org, book, &econ_month)
            .await
            .map_err(refuse_problem)?;
    } else {
        lock_period(conn, org, book, &econ_month)
            .await
            .map_err(refuse_problem)?;
        if open_month != econ_month {
            lock_period(conn, org, book, &open_month)
                .await
                .map_err(refuse_problem)?;
        }
    }
    lock_external_part(
        conn,
        org,
        book,
        cmd.decision_cmd.document_id.as_str(),
        &cmd.decision_cmd.external_part_key,
    )
    .await
    .map_err(refuse_problem)?;

    let body_hash = cmd.body_digest().unwrap_or_else(|_| {
        jcs_sha256_hex(&cmd.decision_cmd.posting_intent_key).unwrap_or_default()
    });
    let key = cmd.decision_cmd.posting_intent_key.clone();

    // Grant soft-period override ONLY when the stored D1 decision explicitly authorizes
    // AdmitOriginalPeriod into a currently SOFT_CLOSED target book period
    // (never HardClosed/BfoApprovedSealed).
    let (book_state, _) = {
        let mut r = PgPeriodRoutingRepo::new(conn, ctx, now_ms, body_hash.clone(), &key);
        r.read_book_period_state(book, &econ_month)
            .await
            .map_err(refuse_problem)?
    };
    let stored_dec = fetch_decision_receipt_by_sql(
        conn,
        DECISION_BY_ID_SQL,
        org,
        cmd.decision_cmd.decision_id.as_str(),
        None,
        None,
    )
    .await
    .map_err(refuse_problem)?;
    let soft_override_reason = (book_state == PeriodLockState::SoftClosed)
        .then_some(stored_dec.as_ref())
        .flatten()
        .filter(|d| d.book_code == book && d.resolution == LateDateResolution::AdmitOriginalPeriod)
        .map(|d| format!("D1 {}: {}", d.decision_id, d.reason));

    let mut repo = PgPeriodRoutingRepo::new(conn, ctx, now_ms, body_hash, &key)
        .with_soft_override_reason(soft_override_reason);
    post_late_document_with_decision(
        &mut repo,
        ctx,
        permissions,
        current_policy_version,
        cmd,
        now_ms,
    )
    .await
}

/// Restores a stored `D1` decision receipt by original `intent_key` within current rights.
/// Returns `403` without leaking decision details if `can_read_source` is revoked.
pub async fn load_late_date_decision_by_intent_key(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    intent_key: &str,
) -> Result<Option<LateDocumentDateDecisionReceipt>, ProblemDetails> {
    if !permissions.can_read_source {
        return Err(source_access_revoked());
    }
    fetch_decision_receipt_by_sql(
        conn,
        DECISION_BY_INTENT_SQL,
        ctx.org_id.as_str(),
        intent_key,
        None,
        None,
    )
    .await
}

/// Restores a posted late-document receipt by original `posting_intent_key` within current rights.
/// Returns `403` without leaking posting details if `can_read_source` is revoked.
pub async fn read_late_posting_by_intent_key(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    posting_intent_key: &str,
) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
    if !permissions.can_read_source {
        return Err(source_access_revoked());
    }
    fetch_posting_receipt_by_sql(
        conn,
        POSTING_BY_INTENT_SQL,
        ctx.org_id.as_str(),
        posting_intent_key,
        None,
    )
    .await
}

/// Restores a posted late-document link by `(org_id, book_code, external_part_key)` within
/// current rights via `aifina_ledger::application::periods::late_posting_by_decision`.
pub async fn read_late_posting_link_by_external_part(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    permissions: LateDateDecisionPermissions,
    book_code: BookScope,
    external_part_key: &str,
) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
    let org = ctx.org_id.to_string();
    let mut repo = PgPeriodRoutingRepo::new(conn, ctx, 0, String::new(), "late-part-read");
    read_late_posting_by_external_part(
        &mut repo,
        ctx,
        permissions,
        &org,
        book_code,
        external_part_key,
    )
    .await
}
