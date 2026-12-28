//! Local SQLite command queue & idempotent confirmation for `CLOUD_REPLICA` mode.
//!
//! In `CLOUD_REPLICA` mode, `RequestPost` is allowed and recorded as `Provisional`
//! (excluded from final totals). Direct `PostDocument`, `FiscalNumbering`,
//! `ReverseEntry`, and `ClosePeriod` are rejected with `409 Conflict` via
//! [`crate::migration_cdc::assert_sqlite_sync_operation_allowed`].

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use aifina_ports::OfflineSyncOperation;
use rusqlite::Connection;

use crate::migration_cdc::assert_sqlite_sync_operation_allowed;

/// Commands routed through the local replica command queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplicaCommandKind {
    /// Allowed in `CLOUD_REPLICA`: requests server-side posting.
    RequestPost,
    /// Forbidden in `CLOUD_REPLICA` (409 Conflict).
    PostDocument,
    /// Forbidden in `CLOUD_REPLICA` (409 Conflict).
    FiscalNumbering,
    /// Forbidden in `CLOUD_REPLICA` (409 Conflict).
    ReverseEntry,
    /// Forbidden in `CLOUD_REPLICA` (409 Conflict).
    ClosePeriod,
}

impl ReplicaCommandKind {
    fn to_offline_op(self) -> Option<OfflineSyncOperation> {
        match self {
            Self::RequestPost => None,
            Self::PostDocument => Some(OfflineSyncOperation::PostDocument),
            Self::FiscalNumbering => Some(OfflineSyncOperation::FiscalNumbering),
            Self::ReverseEntry => Some(OfflineSyncOperation::ReverseEntry),
            Self::ClosePeriod => Some(OfflineSyncOperation::ClosePeriod),
        }
    }
}

/// Lifecycle state of a queued replica command or journal entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplicaEntryState {
    /// Local optimistic state; excluded from final totals.
    Provisional,
    /// Confirmed by server authority with a unique number and receipt.
    Confirmed,
}

/// Idempotent confirmation receipt returned by the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaConfirmationReceipt {
    /// Client idempotency key.
    pub idempotency_key: String,
    /// Server receipt identifier.
    pub receipt_id: String,
    /// Assigned authoritative document/fiscal number.
    pub assigned_number: String,
    /// Assigned journal entry identifier.
    pub entry_id: String,
    /// True when returned from replay after a lost response.
    pub replayed: bool,
}

/// Entry tracked by the local replica queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaQueuedEntry {
    /// Client idempotency key.
    pub idempotency_key: String,
    /// Organization identifier.
    pub org_id: String,
    /// Monetary amount in ISO 4217 minor units.
    pub amount_minor: i64,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Current lifecycle state (`Provisional` or `Confirmed`).
    pub state: ReplicaEntryState,
    /// Confirmation receipt once confirmed.
    pub receipt: Option<ReplicaConfirmationReceipt>,
}

/// Checks admissibility of a command against `sync_cursor.mode` in SQLite.
///
/// Allows `RequestPost` in `CLOUD_REPLICA`; rejects direct `PostDocument`,
/// `FiscalNumbering`, `ReverseEntry`, and `ClosePeriod` with `409 Conflict`.
pub fn assert_replica_command_allowed(
    conn: &Connection,
    org_id: &str,
    kind: ReplicaCommandKind,
) -> Result<(), ProblemDetails> {
    if let Some(op) = kind.to_offline_op() {
        return assert_sqlite_sync_operation_allowed(conn, org_id, op);
    }
    Ok(())
}

/// In-memory/adapter command queue enforcing single-receipt idempotent confirmation
/// and excluding `Provisional` entries from final totals.
#[derive(Debug, Default)]
pub struct ReplicaCommandQueue {
    entries: BTreeMap<String, ReplicaQueuedEntry>,
    assigned_numbers: usize,
    journal_entries: usize,
    receipts: usize,
}

impl ReplicaCommandQueue {
    /// Creates an empty replica command queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueues a `RequestPost` command as `Provisional` after verifying SQLite sync mode.
    pub fn enqueue(
        &mut self,
        conn: &Connection,
        org_id: &str,
        kind: ReplicaCommandKind,
        idempotency_key: &str,
        amount_minor: i64,
        currency: &str,
    ) -> Result<ReplicaQueuedEntry, ProblemDetails> {
        assert_replica_command_allowed(conn, org_id, kind)?;
        if let Some(existing) = self.entries.get(idempotency_key) {
            return Ok(existing.clone());
        }
        let entry = ReplicaQueuedEntry {
            idempotency_key: idempotency_key.to_owned(),
            org_id: org_id.to_owned(),
            amount_minor,
            currency: currency.to_owned(),
            state: ReplicaEntryState::Provisional,
            receipt: None,
        };
        self.entries
            .insert(idempotency_key.to_owned(), entry.clone());
        Ok(entry)
    }

    /// Confirms a queued command idempotently.
    ///
    /// Replaying after a lost response returns the exact same receipt with `replayed = true`
    /// and leaves strictly one number, one journal entry, and one receipt.
    pub fn confirm(
        &mut self,
        idempotency_key: &str,
        assigned_number: &str,
        entry_id: &str,
        receipt_id: &str,
    ) -> Result<ReplicaConfirmationReceipt, ProblemDetails> {
        let entry = self.entries.get_mut(idempotency_key).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.not_found",
                format!("queued command `{idempotency_key}` not found"),
            )
            .with_status(404)
        })?;
        if let Some(existing) = &entry.receipt {
            let mut replayed = existing.clone();
            replayed.replayed = true;
            return Ok(replayed);
        }
        self.assigned_numbers += 1;
        self.journal_entries += 1;
        self.receipts += 1;
        let receipt = ReplicaConfirmationReceipt {
            idempotency_key: idempotency_key.to_owned(),
            receipt_id: receipt_id.to_owned(),
            assigned_number: assigned_number.to_owned(),
            entry_id: entry_id.to_owned(),
            replayed: false,
        };
        entry.state = ReplicaEntryState::Confirmed;
        entry.receipt = Some(receipt.clone());
        Ok(receipt)
    }

    /// Computes final totals per currency strictly from `Confirmed` entries.
    /// `Provisional` entries are excluded.
    #[must_use]
    pub fn final_totals_minor(&self) -> BTreeMap<String, i64> {
        let mut totals = BTreeMap::new();
        for entry in self.entries.values() {
            if entry.state == ReplicaEntryState::Confirmed {
                *totals.entry(entry.currency.clone()).or_insert(0) += entry.amount_minor;
            }
        }
        totals
    }

    /// Number of unique authoritative numbers assigned.
    #[must_use]
    pub fn assigned_numbers_count(&self) -> usize {
        self.assigned_numbers
    }

    /// Number of unique journal entries created.
    #[must_use]
    pub fn journal_entries_count(&self) -> usize {
        self.journal_entries
    }

    /// Number of unique confirmation receipts issued.
    #[must_use]
    pub fn receipts_count(&self) -> usize {
        self.receipts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn open_cloud_replica_db(org_id: &str) -> Connection {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE sync_cursor (
                org_id TEXT PRIMARY KEY,
                mode   TEXT NOT NULL
            );",
        )
        .expect("create sync_cursor");
        conn.execute(
            "INSERT INTO sync_cursor (org_id, mode) VALUES (?1, 'CLOUD_REPLICA')",
            params![org_id],
        )
        .expect("insert CLOUD_REPLICA cursor");
        conn
    }

    #[test]
    fn cloud_replica_allows_request_post_and_rejects_direct_ops_with_409() {
        let org = "org_01J00000000000000000000101";
        let conn = open_cloud_replica_db(org);
        let mut queue = ReplicaCommandQueue::new();

        let queued = queue
            .enqueue(
                &conn,
                org,
                ReplicaCommandKind::RequestPost,
                "idem_1",
                12_500,
                "RUB",
            )
            .expect("RequestPost must be allowed in CLOUD_REPLICA");
        assert_eq!(queued.state, ReplicaEntryState::Provisional);

        for forbidden in [
            ReplicaCommandKind::PostDocument,
            ReplicaCommandKind::FiscalNumbering,
            ReplicaCommandKind::ReverseEntry,
            ReplicaCommandKind::ClosePeriod,
        ] {
            let err = queue
                .enqueue(&conn, org, forbidden, "idem_bad", 1_000, "RUB")
                .expect_err("direct op must be rejected in CLOUD_REPLICA");
            assert_eq!(err.status, 409, "{forbidden:?} must return 409");
        }
    }

    #[test]
    fn replay_leaves_single_number_entry_receipt_and_excludes_provisional_from_totals() {
        let org = "org_01J00000000000000000000102";
        let conn = open_cloud_replica_db(org);
        let mut queue = ReplicaCommandQueue::new();

        queue
            .enqueue(
                &conn,
                org,
                ReplicaCommandKind::RequestPost,
                "idem_a",
                10_000,
                "RUB",
            )
            .expect("enqueue confirmed candidate");
        queue
            .enqueue(
                &conn,
                org,
                ReplicaCommandKind::RequestPost,
                "idem_b",
                5_000,
                "RUB",
            )
            .expect("enqueue provisional entry");

        // Before confirmation, PROVISIONAL entries are excluded from final totals.
        assert!(queue.final_totals_minor().is_empty());

        let first = queue
            .confirm("idem_a", "NUM-0001", "ent_0001", "rcp_0001")
            .expect("first confirm");
        assert!(!first.replayed);

        // Replay after lost response returns identical receipt and does not duplicate.
        let second = queue
            .confirm("idem_a", "NUM-0002", "ent_0002", "rcp_0002")
            .expect("replayed confirm");
        assert!(second.replayed);
        assert_eq!(second.assigned_number, "NUM-0001");
        assert_eq!(second.entry_id, "ent_0001");
        assert_eq!(second.receipt_id, "rcp_0001");
        assert_eq!(queue.assigned_numbers_count(), 1);
        assert_eq!(queue.journal_entries_count(), 1);
        assert_eq!(queue.receipts_count(), 1);

        // Only confirmed idem_a (10_000) is in final totals; provisional idem_b (5_000) is excluded.
        let totals = queue.final_totals_minor();
        assert_eq!(totals.get("RUB").copied(), Some(10_000));
    }
}
