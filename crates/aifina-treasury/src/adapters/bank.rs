//! Banking CQRS admission and cross-dialect period checks for native and remote hosts.
use super::sql::{forecast, treasury_requests};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;

pub mod model;

/// Unsigned payment orders and bank receipts.
pub mod payment_orders {
    /// Create an immutable local draft.
    pub const CREATE: &str = "bank.payment_order.create";
    /// Tenant payment order and its bank receipt.
    pub const VIEW: &str = "bank.payment_order";
}

/// Acquiring settlement commands and projections.
pub mod acquiring {
    /// Command key shared by HTTP and the native bridge.
    pub const RECONCILE: &str = "treasury.reconcile_acquiring_settlement";
    /// Read back a batch in its owning organization.
    pub const VIEW: &str = "bank.acquiring.batch";
}

/// Statement imports, categorization and transaction queries.
pub mod statement {
    /// Import a sandboxed file into the authenticated organization.
    pub const IMPORT: &str = "bank.statements.import_file";
    /// Queue a pull from a registered connection.
    pub const SYNC: &str = "bank.connections.sync";
    /// Create an accounting draft for a settled transaction.
    pub const CATEGORIZE: &str = "bank.transactions.categorize";
    /// Append a human-authored article revision without creating a draft.
    pub const ARTICLE_REVISE: &str = "bank.transactions.article.revise";
    /// Scoped statement transaction projection.
    pub const TRANSACTIONS: &str = "bank.transactions";
    /// Scoped movement history with append-only source provenance.
    pub const MOVEMENTS: &str = "bank.statements.movements";
    /// Open a durable dispute record bound to a staged source line.
    pub const DISPUTE_OPEN: &str = "bank.statement.dispute.open";
    /// Record an append-only human decision on an existing dispute.
    pub const DISPUTE_DECIDE: &str = "bank.statement.dispute.decide";
    /// Read a dispute record within the caller's organization and role.
    pub const DISPUTE_READ: &str = "bank.statement.dispute";
    /// Create an immutable statement selection review snapshot (no drafts/postings).
    pub const SELECTION_REVIEW_CREATE: &str = "bank.statements.selection_review.create";
    /// Compare a saved selection review snapshot against current proposals and DB rows.
    pub const SELECTION_REVIEW_COMPARE: &str = "bank.statements.selection_review.compare";
    /// Accept only unchanged rows from a saved selection review snapshot.
    pub const SELECTION_ACCEPT: &str = "bank.statements.selection_review.accept";
    /// Read durable status of a selection acceptance intent.
    pub const SELECTION_ACCEPT_STATUS: &str = "bank.statements.selection_review.accept.status";
    /// Hand off accepted statement decisions into the draft posting queue.
    pub const POSTING_QUEUE_ENQUEUE: &str = "bank.statements.posting_queue.enqueue";
    /// Read durable draft-link status of a posting queue intent.
    pub const POSTING_QUEUE_STATUS: &str = "bank.statements.posting_queue.status";
    /// Post an explicitly confirmed list of queued statement drafts.
    pub const POSTING_BATCH_POST: &str = "bank.statements.posting_batch.post";
    /// Read durable status and per-row history of a confirmed posting batch.
    pub const POSTING_BATCH_STATUS: &str = "bank.statements.posting_batch.status";
    /// Alias retained for callers referencing the `SELECTION_REVIEW_ACCEPT` name.
    pub const SELECTION_REVIEW_ACCEPT: &str = SELECTION_ACCEPT;
    /// Alias retained for callers referencing the `SELECTION_REVIEW_ACCEPT_STATUS` name.
    pub const SELECTION_REVIEW_ACCEPT_STATUS: &str = SELECTION_ACCEPT_STATUS;
}

/// Human resolution of a statement incident.
pub const RESOLVE_INCIDENT: &str = "bank.statement.resolve_shield_incident";

/// CQRS key for unsigned draft upload.
pub const DRAFT: &str = "bank.push_payment_order_draft";
/// Dynamic QR registration command.
pub const QR: &str = "bank.generate_sbp_qr";
/// Internal command admitted only from verified ingress.
pub const NOTICE: &str = "bank.statement_notification";
/// Read model with no vault handles.
pub const CONNECTIONS: &str = "bank.connections";

/// Capability checked before command replay and on mutation.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        forecast::GENERATE => Some(treasury_requests::CREATE),
        DRAFT => Some("bank.draft.push_unsigned"),
        QR | payment_orders::CREATE => Some("bank.draft.create"),
        statement::POSTING_BATCH_POST => Some("doc.primary.post"),
        acquiring::RECONCILE
        | statement::CATEGORIZE
        | statement::ARTICLE_REVISE
        | statement::DISPUTE_DECIDE
        | statement::SELECTION_REVIEW_CREATE
        | statement::SELECTION_ACCEPT
        | statement::POSTING_QUEUE_ENQUEUE
        | RESOLVE_INCIDENT => Some("bank.statement.post"),
        statement::IMPORT
        | statement::SYNC
        | statement::DISPUTE_OPEN
        | statement::SELECTION_REVIEW_CREATE
        | statement::SELECTION_REVIEW_ACCEPT
        | NOTICE
        | crate::statement_import::STAGE_FILE_COMMAND
        | crate::statement_import::REQUEST_SYNC_COMMAND
        | crate::statement_import::ACCEPT_COMMAND
        | crate::statement_import::CANCEL_COMMAND => Some("bank.statement.import_match"),
        _ => treasury_requests::command_ability(key),
    }
}
/// Capability protecting the connection projection.
pub fn query_ability(key: &str) -> Option<&'static str> {
    if key == treasury_requests::BINDING {
        return Some(treasury_requests::APPROVE);
    }
    if matches!(
        key,
        forecast::VIEW
            | forecast::cockpit::VIEW
            | forecast::cockpit::DAY_COMPOSITION_VIEW
            | treasury_requests::CALENDAR
            | treasury_requests::DEFERRAL_LOOKUP
            | treasury_requests::APPROVAL_QUEUE
            | treasury_requests::LIMITS
            | treasury_requests::HISTORY
            | treasury_requests::PLAN_FACT
    ) {
        return Some(treasury_requests::READ);
    }
    if key == model::PREVIEW {
        return Some("bank.statement.post");
    }
    matches!(
        key,
        CONNECTIONS
            | payment_orders::VIEW
            | statement::TRANSACTIONS
            | statement::MOVEMENTS
            | statement::DISPUTE_READ
            | statement::SELECTION_REVIEW_COMPARE
            | statement::SELECTION_ACCEPT_STATUS
            | statement::POSTING_QUEUE_STATUS
            | statement::POSTING_BATCH_STATUS
            | acquiring::VIEW
            | crate::statement_import::READ_ATTEMPT_QUERY
            | crate::statement_import::LOOKUP_BY_INTENT_QUERY
            | crate::statement_import::UNPROCESSED_REPORT_QUERY
            | crate::statement_import::READ_RECEIPT_QUERY
    )
    .then_some("bank.statement.read")
}

/// Organization-wide operations require full direction visibility.
pub fn full_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization-wide bank scope required",
        )
        .with_status(403));
    }
    Ok(())
}

/// Block a hard close on open incidents before checking daily balance gaps.
/// Both checks run in the same statement and retain the original error priority.
pub async fn check_close(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    date: aifina_core::BusinessDate,
) -> Result<(), ProblemDetails> {
    let month = format!("{:04}-{:02}", date.inner().year(), date.inner().month());
    let rows = db
        .query_rows(
            "SELECT CASE WHEN EXISTS (
            SELECT 1 FROM bnk_statement_tx t JOIN treasury_shield_incident i
                ON i.org_id=t.org_id AND i.statement_tx_id=t.id
            WHERE t.org_id=$1 AND substr(CAST(t.booking_date AS TEXT),1,7)=$2 AND i.status='OPEN'
         ) THEN 1 WHEN EXISTS (
            SELECT 1 FROM bnk_daily_balance WHERE org_id=$1 AND substr(balance_date,1,7)=$2
                AND (movement_variance_minor<>0 OR variance_minor<>0)
         ) THEN 2 ELSE 0 END AS blocker",
            vec![ctx.org_id.as_str().into(), month.into()],
        )
        .await?;
    let detail = match rows.first().map(|row| row.i("blocker")).transpose()? {
        Some(0) => return Ok(()),
        Some(1) => "IGK_EXTERNAL_VIOLATION",
        Some(2) => "Unreconciled bank balance in closing month",
        _ => return Err(super::sql::statement_rows::invalid("missing bank check")),
    };
    Err(
        ProblemDetails::from_code("aifina.ledger.period_close_blocked_by_bank_gap", detail)
            .with_status(409),
    )
}
