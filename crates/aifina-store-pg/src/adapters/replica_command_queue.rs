//! Server-side PG adapter for `CLOUD_REPLICA` command admissibility and idempotent confirmation.
//!
//! Reuses [`crate::sync::assert_cloud_offline_allowed`] and
//! [`crate::sync::assert_offline_push_command_admissible`] so direct
//! `PostDocument`, `FiscalNumbering`, `ReverseEntry`, and `ClosePeriod`
//! are rejected with `409 Conflict`, while `RequestPost` is allowed.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;

use crate::sync::{
    OfflineSyncOperation, assert_cloud_offline_allowed, assert_offline_push_command_admissible,
};

/// Server-side admissibility check for commands arriving from a `CLOUD_REPLICA` client.
///
/// Allows `request_post` / `RequestPost`. Rejects direct `PostDocument`,
/// `FiscalNumbering`, `ReverseEntry`, and `ClosePeriod` with `409 Conflict`.
pub fn assert_replica_push_admissible(
    op: Option<OfflineSyncOperation>,
    command_type: &str,
) -> Result<(), ProblemDetails> {
    if matches!(command_type, "request_post" | "RequestPost") && op.is_none() {
        return Ok(());
    }
    if let Some(sync_op) = op {
        assert_cloud_offline_allowed("CLOUD_REPLICA", sync_op)?;
    }
    assert_offline_push_command_admissible(command_type)
}

/// Lifecycle state of a replicated command on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplicaConfirmationState {
    /// Pending confirmation; excluded from final totals.
    Provisional,
    /// Confirmed by server authority.
    Confirmed,
}

/// Confirmation receipt returned to the replica (idempotent on `idempotency_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerReplicaReceipt {
    /// Client idempotency key.
    pub idempotency_key: String,
    /// Assigned authoritative document/fiscal number.
    pub assigned_number: String,
    /// Assigned journal entry identifier.
    pub entry_id: String,
    /// Server receipt identifier.
    pub receipt_id: String,
    /// True when returned from replay after a lost response.
    pub replayed: bool,
}

#[derive(Debug, Clone)]
struct RecordedCommand {
    amount_minor: i64,
    currency: String,
    state: ReplicaConfirmationState,
    receipt: Option<ServerReplicaReceipt>,
}

/// Tracks idempotent confirmation state and final totals (excluding `Provisional`).
#[derive(Debug, Default)]
pub struct ReplicaConfirmationLedger {
    commands: BTreeMap<String, RecordedCommand>,
    numbers: usize,
    entries: usize,
    receipts: usize,
}

impl ReplicaConfirmationLedger {
    /// Creates an empty confirmation ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a `RequestPost` command as `Provisional` after admissibility check.
    pub fn record_request_post(
        &mut self,
        idempotency_key: &str,
        amount_minor: i64,
        currency: &str,
    ) -> Result<(), ProblemDetails> {
        assert_replica_push_admissible(None, "RequestPost")?;
        self.commands
            .entry(idempotency_key.to_owned())
            .or_insert_with(|| RecordedCommand {
                amount_minor,
                currency: currency.to_owned(),
                state: ReplicaConfirmationState::Provisional,
                receipt: None,
            });
        Ok(())
    }

    /// Confirms a recorded command idempotently on `idempotency_key`.
    pub fn confirm_idempotent(
        &mut self,
        idempotency_key: &str,
        assigned_number: &str,
        entry_id: &str,
        receipt_id: &str,
    ) -> Result<ServerReplicaReceipt, ProblemDetails> {
        let rec = self.commands.get_mut(idempotency_key).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.not_found",
                format!("command `{idempotency_key}` not found"),
            )
            .with_status(404)
        })?;
        if let Some(existing) = &rec.receipt {
            let mut replayed = existing.clone();
            replayed.replayed = true;
            return Ok(replayed);
        }
        self.numbers += 1;
        self.entries += 1;
        self.receipts += 1;
        let receipt = ServerReplicaReceipt {
            idempotency_key: idempotency_key.to_owned(),
            assigned_number: assigned_number.to_owned(),
            entry_id: entry_id.to_owned(),
            receipt_id: receipt_id.to_owned(),
            replayed: false,
        };
        rec.state = ReplicaConfirmationState::Confirmed;
        rec.receipt = Some(receipt.clone());
        Ok(receipt)
    }

    /// Final totals per currency strictly from `Confirmed` entries.
    #[must_use]
    pub fn final_totals_minor(&self) -> BTreeMap<String, i64> {
        let mut totals = BTreeMap::new();
        for rec in self.commands.values() {
            if rec.state == ReplicaConfirmationState::Confirmed {
                *totals.entry(rec.currency.clone()).or_insert(0) += rec.amount_minor;
            }
        }
        totals
    }

    /// Counts of `(numbers, journal_entries, receipts)`.
    #[must_use]
    pub fn counts(&self) -> (usize, usize, usize) {
        (self.numbers, self.entries, self.receipts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replica_push_allows_request_post_and_rejects_direct_ops_with_409() {
        assert!(assert_replica_push_admissible(None, "RequestPost").is_ok());

        for (op, cmd_type) in [
            (Some(OfflineSyncOperation::PostDocument), "PostDocument"),
            (
                Some(OfflineSyncOperation::FiscalNumbering),
                "FiscalNumbering",
            ),
            (Some(OfflineSyncOperation::ReverseEntry), "ReverseEntry"),
            (Some(OfflineSyncOperation::ClosePeriod), "ClosePeriod"),
        ] {
            let err = assert_replica_push_admissible(op, cmd_type)
                .expect_err("direct op must be rejected in CLOUD_REPLICA");
            assert_eq!(err.status, 409, "{cmd_type} must return 409");
        }
    }

    #[test]
    fn confirm_idempotent_leaves_one_number_entry_receipt_and_excludes_provisional() {
        let mut ledger = ReplicaConfirmationLedger::new();
        ledger
            .record_request_post("idem_1", 25_000, "RUB")
            .expect("record confirmed candidate");
        ledger
            .record_request_post("idem_2", 7_500, "RUB")
            .expect("record provisional");

        assert!(ledger.final_totals_minor().is_empty());

        let first = ledger
            .confirm_idempotent("idem_1", "DOC-1", "ent_1", "rcp_1")
            .expect("confirm once");
        assert!(!first.replayed);

        let replay = ledger
            .confirm_idempotent("idem_1", "DOC-2", "ent_2", "rcp_2")
            .expect("replay confirm");
        assert!(replay.replayed);
        assert_eq!(replay.assigned_number, "DOC-1");
        assert_eq!(replay.entry_id, "ent_1");
        assert_eq!(replay.receipt_id, "rcp_1");
        assert_eq!(ledger.counts(), (1, 1, 1));
        assert_eq!(
            ledger.final_totals_minor().get("RUB").copied(),
            Some(25_000)
        );
    }
}
